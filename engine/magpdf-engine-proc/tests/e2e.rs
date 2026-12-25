//! 引擎进程的端到端测试：启动 `magpdf-engine` 可执行文件，像主进程那样用命名管道和共享内存与它对话
//! （《接口协议》第 3、4、6、7 节）。每个测试起一个自己的引擎进程，管道名和会话 ID 各不相同。
// 测试代码允许 unwrap/expect（《工程规范》4）；集成测试不在 #[cfg(test)] 下，需显式放开。
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod encrypted_pdf;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use encrypted_pdf::{ALL_HANDLERS, Encrypted, Handler};
use magpdf_content::PdfDocument;
use magpdf_content::pdf::object::PdfObject;
use magpdf_ipc::messages::{ErrorCode, JobSpec, PROTOCOL_VERSION, event, method};
use magpdf_ipc::{frame, pipe, shm};
use pdfium_sys::{Document, Library, RenderFlags, RenderOptions};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::NamedPipeClient;

/// 单次等待的上限。正常情况下每一步都是毫秒级，超时说明引擎卡住了。
const STEP_TIMEOUT: Duration = Duration::from_secs(30);

fn sample(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/synthetic")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

/// 测试自己在系统临时目录里建的一个目录。测试结束时（断言失败、panic 时也一样）整个删掉，只删这一个。
struct TempDir(PathBuf);

impl TempDir {
    /// 建 `magpdf-<name>-<进程号>-<随机串>`。
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "magpdf-{name}-{}-{}",
            std::process::id(),
            pipe::random_token(6).unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl std::ops::Deref for TempDir {
    type Target = std::path::Path;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<std::path::Path> for TempDir {
    fn as_ref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // 刚结束的进程可能还没放开里面的文件，试几次
        for _ in 0..50 {
            match std::fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        eprintln!("临时目录没删掉：{}", self.0.display());
    }
}

/// 一个被测的引擎进程，加上测试这一侧（扮演主进程）的连接。
struct Engine {
    child: Child,
    /// 测试这一侧的管道句柄；`hang_up` 之后是 `None`。
    client: Option<NamedPipeClient>,
    session: String,
    recovery: PathBuf,
    next_id: u64,
    /// 已经读到、还没被取走的响应：`(id, 到达时刻, result 或 error)`。
    responses: Vec<(u64, Instant, Result<Value, Value>)>,
    /// 已经读到、还没被取走的事件：`(到达时刻, 事件名, 参数)`。
    events: Vec<(Instant, String, Value)>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // 进程退出以后删它自己的缓存目录和恢复文件（恢复文件留给下一个引擎的测试先把 `recovery` 清空）
        if self.recovery == default_recovery(&self.session) {
            // 放在临时目录里的默认恢复文件，旁边可能有它记下的自动备份
            let state: Option<Value> = std::fs::read(&self.recovery)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
            let docs = state.as_ref().and_then(|state| state["docs"].as_array());
            for snapshot in docs
                .into_iter()
                .flatten()
                .filter_map(|doc| doc["snapshot"].as_str())
            {
                let _ = std::fs::remove_file(snapshot);
            }
        }
        if !self.recovery.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.recovery);
            let _ = std::fs::remove_file(self.recovery.with_extension("json.tmp"));
        }
        let _ = std::fs::remove_dir_all(self.cache_dir());
    }
}

/// 没给恢复文件时每个引擎用的那一个。
fn default_recovery(session: &str) -> PathBuf {
    std::env::temp_dir().join(format!("magpdf-{session}.json"))
}

impl Engine {
    /// 启动引擎并连上管道。`recovery` 为 `None` 时用一个本测试独有的恢复文件。
    async fn start(recovery: Option<PathBuf>) -> Self {
        Self::start_with(recovery, &[]).await
    }

    /// 同上，另给引擎进程设几个环境变量。
    async fn start_with(recovery: Option<PathBuf>, envs: &[(&str, &str)]) -> Self {
        let token = pipe::random_token(8).unwrap();
        let pipe_name = pipe::pipe_name(std::process::id(), &token);
        let session = format!("e2e-{}-{token}", std::process::id());
        let recovery = recovery.unwrap_or_else(|| default_recovery(&session));
        let child = Command::new(env!("CARGO_BIN_EXE_magpdf-engine"))
            .args(["--pipe", &pipe_name, "--session", &session, "--slots", "16"])
            .arg("--recovery")
            .arg(&recovery)
            .env("MAGPDF_LOG", "warn")
            .envs(envs.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("启动 magpdf-engine");
        let started = Instant::now();
        let client = loop {
            match pipe::connect_client(&pipe_name) {
                Ok(client) => break client,
                Err(e) if started.elapsed() < STEP_TIMEOUT => {
                    let _ = e;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => panic!("连不上引擎的管道：{e}"),
            }
        };
        Self {
            child,
            client: Some(client),
            session,
            recovery,
            next_id: 1,
            responses: Vec::new(),
            events: Vec::new(),
        }
    }

    fn pipe(&mut self) -> &mut NamedPipeClient {
        self.client.as_mut().expect("管道已经关掉了")
    }

    /// 关掉测试这一侧的管道句柄。在引擎看来，这和主进程被结束是一回事。
    fn hang_up(&mut self) {
        self.client = None;
    }

    /// 发一条请求，不等响应。
    async fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let framed = frame::encode(&request).unwrap();
        self.pipe().write_all(&framed).await.unwrap();
        id
    }

    /// 从管道读一条消息，按种类记进 `responses` 或 `events`。
    async fn read_one(&mut self) {
        let read = async {
            let mut len = [0u8; 4];
            self.pipe().read_exact(&mut len).await.unwrap();
            let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
            self.pipe().read_exact(&mut body).await.unwrap();
            body
        };
        let body = tokio::time::timeout(STEP_TIMEOUT, read)
            .await
            .expect("等引擎的消息超时");
        let at = Instant::now();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["jsonrpc"], "2.0", "{value}");
        if let Some(id) = value.get("id").and_then(Value::as_u64) {
            let outcome = match value.get("error") {
                Some(error) => Err(error.clone()),
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            self.responses.push((id, at, outcome));
        } else {
            let name = value["method"]
                .as_str()
                .expect("事件要有 method")
                .to_owned();
            self.events.push((at, name, value["params"].clone()));
        }
    }

    fn has_response(&self, id: u64) -> bool {
        self.responses.iter().any(|(got, ..)| *got == id)
    }

    /// 等某条请求的响应，返回到达时刻和结果。
    async fn response(&mut self, id: u64) -> (Instant, Result<Value, Value>) {
        loop {
            if let Some(i) = self.responses.iter().position(|(got, ..)| *got == id) {
                let (_, at, outcome) = self.responses.remove(i);
                return (at, outcome);
            }
            self.read_one().await;
        }
    }

    /// 发请求并等成功的响应。
    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        match self.response(id).await.1 {
            Ok(result) => result,
            Err(error) => panic!("{method} 失败：{error}"),
        }
    }

    /// 发请求并等错误响应。
    async fn call_err(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        match self.response(id).await.1 {
            Ok(result) => panic!("{method} 应该失败，却返回了 {result}"),
            Err(error) => error,
        }
    }

    /// 等一条指定名字的事件，返回到达时刻和参数。
    async fn event(&mut self, name: &str) -> (Instant, Value) {
        loop {
            if let Some(i) = self.events.iter().position(|(_, got, _)| got == name) {
                let (at, _, params) = self.events.remove(i);
                return (at, params);
            }
            self.read_one().await;
        }
    }

    /// 每个引擎一个缓存目录（识别缓存在它下面），测试之间互不影响。
    fn cache_dir(&self) -> PathBuf {
        std::env::temp_dir().join(format!("magpdf-e2e-cache-{}", self.session))
    }

    async fn hello(&mut self) -> Value {
        let dir = std::env::temp_dir().to_string_lossy().into_owned();
        let cache = self.cache_dir().to_string_lossy().into_owned();
        self.call(
            method::SESSION_HELLO,
            json!({
                "protocol": PROTOCOL_VERSION,
                "appVersion": env!("CARGO_PKG_VERSION"),
                "locale": "zh-CN",
                "userDataDir": dir,
                "cacheDir": cache,
                "sessionId": self.session,
                "recoveryFile": self.recovery.to_string_lossy(),
            }),
        )
        .await
    }

    async fn open(&mut self, name: &str) -> u64 {
        let doc = self
            .call(method::DOC_OPEN, json!({ "path": sample(name) }))
            .await;
        doc["docId"].as_u64().expect("docId")
    }

    /// 请求渲染一块瓦片，等它的 `render.tileReady`。返回（从发请求到事件到达的时间，事件参数）。
    async fn render_tile(&mut self, doc_id: u64, scale: f64, x: u32, y: u32) -> (Duration, Value) {
        self.render_tile_of(doc_id, scale, (x, y), None).await
    }

    /// 同上；`layer` 有值时只画页面的一层（分层渲染，方案 3.2）。
    async fn render_tile_of(
        &mut self,
        doc_id: u64,
        scale: f64,
        (x, y): (u32, u32),
        layer: Option<Value>,
    ) -> (Duration, Value) {
        let sent = Instant::now();
        let mut params = json!({
            "docId": doc_id,
            "pageId": 0,
            "scale": scale,
            "tiles": [{ "x": x, "y": y }],
            "priority": "visible",
        });
        if let Some(layer) = layer {
            params["layer"] = layer;
        }
        let result = self.call(method::RENDER_TILES, params).await;
        let request_id = result["requestIds"][0].as_u64().expect("requestIds");
        let (at, ready) = self.event(event::RENDER_TILE_READY).await;
        assert_eq!(ready["requestId"], request_id, "{ready}");
        (at.duration_since(sent), ready)
    }

    /// 第一页的全部对象（`obj.list`），按层级从下到上。
    async fn objects(&mut self, doc_id: u64) -> Vec<Value> {
        let list = self
            .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 0 }))
            .await;
        list.as_array().expect("obj.list 返回数组").clone()
    }

    /// 发一条修改命令（或撤销、重做），取回新的版本号和随之而来的 `doc.changed`。
    async fn edit(&mut self, method: &str, params: Value) -> (u64, Value) {
        let result = self.call(method, params).await;
        let version = result["version"].as_u64().expect("version");
        let (_, changed) = self.event(event::DOC_CHANGED).await;
        assert_eq!(changed["version"], version, "{changed}");
        (version, changed)
    }

    /// 恢复文件现在的内容；还没有写过时是 `Value::Null`。
    fn recovery_state(&self) -> Value {
        std::fs::read(&self.recovery)
            .ok()
            .map_or(Value::Null, |bytes| serde_json::from_slice(&bytes).unwrap())
    }

    /// 恢复文件里记了几份文档。
    fn recovery_docs(&self) -> usize {
        self.recovery_state()["docs"].as_array().map_or(0, Vec::len)
    }
}

#[tokio::test]
async fn hello_open_render_and_read_the_tile_from_shared_memory() {
    let mut engine = Engine::start(None).await;
    let hello = engine.hello().await;
    assert_eq!(hello["protocol"], PROTOCOL_VERSION);
    assert_eq!(hello["restored"], json!([]));
    assert!(
        hello["pdfiumRevision"]
            .as_str()
            .is_some_and(|s| s.starts_with("pdfium ")),
        "{hello}"
    );

    let doc = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("freight-bl-composite.pdf") }),
        )
        .await;
    assert_eq!(doc["pageCount"], 1, "{doc}");
    let doc_id = doc["docId"].as_u64().unwrap();

    // 1 倍缩放下左上角那块瓦片盖住大半页，里面一定有内容。
    let region = shm::open(&engine.session).unwrap();
    let (_, ready) = engine.render_tile(doc_id, 1.0, 0, 0).await;
    assert_eq!(
        (&ready["docId"], &ready["pageId"], &ready["x"], &ready["y"]),
        (&json!(doc_id), &json!(0), &json!(0), &json!(0)),
        "{ready}"
    );
    assert_eq!(ready["scale"], 1.0);
    assert_eq!(ready["version"], 0);
    let slot = u32::try_from(ready["slot"].as_u64().unwrap()).unwrap();
    let generation = u32::try_from(ready["generation"].as_u64().unwrap()).unwrap();
    let pixels = region.read_tile(slot, generation).unwrap();
    assert_eq!(pixels.len(), shm::TILE_BYTES);
    let inked = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] < 250 || px[1] < 250 || px[2] < 250)
        .count();
    assert!(
        inked > 1000,
        "瓦片里应该有页面内容，非白像素只有 {inked} 个"
    );

    // 代数对不上的读取被拒绝，主进程据此返回 410。
    assert!(region.read_tile(slot, generation + 2).is_err());
    let stale = engine
        .call_err(
            method::TILE_FETCH,
            json!({ "slot": slot, "generation": generation + 2 }),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::TileGenerationStale.code());

    // 不在左上角的瓦片也要取对地方：这块落在表格中间，一定有内容（平移方向反了的话整块是白的）。
    // 缩放倍数原样用、原样带回：界面的缩放档是 √2 的幂乘 96/72，不是整的千分位。
    let scale = 3.771_236_f32;
    let (_, ready) = engine.render_tile(doc_id, f64::from(scale), 512, 512).await;
    assert_eq!((&ready["x"], &ready["y"]), (&json!(512), &json!(512)));
    assert_eq!(ready["scale"].as_f64().map(|s| s as f32), Some(scale));
    let slot = u32::try_from(ready["slot"].as_u64().unwrap()).unwrap();
    let generation = u32::try_from(ready["generation"].as_u64().unwrap()).unwrap();
    let pixels = region.read_tile(slot, generation).unwrap();
    let inked = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] < 250 || px[1] < 250 || px[2] < 250)
        .count();
    assert!(
        inked > 1000,
        "(512, 512) 那块瓦片里应该有页面内容，非白像素只有 {inked} 个"
    );

    // 缩放倍数不是正数：直接拒绝，不排渲染。
    for scale in [0.0, -1.0] {
        let invalid = engine
            .call_err(
                method::RENDER_TILES,
                json!({
                    "docId": doc_id,
                    "pageId": 0,
                    "scale": scale,
                    "tiles": [{ "x": 0, "y": 0 }],
                    "priority": "visible",
                }),
            )
            .await;
        assert_eq!(invalid["code"], ErrorCode::InvalidArgument.code());
    }
}

/// `doc.snapshot` 给出每一页的显示尺寸：旋转 90° 和 270° 的页宽高互换。
#[tokio::test]
async fn doc_snapshot_lists_pages_in_display_orientation() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("struct-page-rotate.pdf").await;
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(
        snapshot,
        json!({
            "version": 0,
            "pages": [
                { "pageId": 0, "index": 0, "width": 200.0, "height": 300.0, "fidelity": "pending" },
                { "pageId": 1, "index": 1, "width": 300.0, "height": 200.0, "fidelity": "pending" },
                { "pageId": 2, "index": 2, "width": 200.0, "height": 300.0, "fidelity": "pending" },
            ],
        })
    );
    let missing = engine
        .call_err(method::DOC_SNAPSHOT, json!({ "docId": doc_id + 100 }))
        .await;
    assert_eq!(missing["code"], ErrorCode::InvalidArgument.code());

    // 指定了页：按给出的顺序只返回这几页，带上旋转和可见区域，界面靠这两样把对象坐标换算到画布上。
    let detailed = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [2, 0] }),
        )
        .await;
    assert_eq!(
        detailed["pages"],
        json!([
            { "pageId": 2, "index": 2, "width": 200.0, "height": 300.0,
              "fidelity": "pending", "rotate": 270, "cropBox": [0.0, 0.0, 300.0, 200.0] },
            { "pageId": 0, "index": 0, "width": 200.0, "height": 300.0,
              "fidelity": "pending", "rotate": 90, "cropBox": [0.0, 0.0, 300.0, 200.0] },
        ])
    );
    let no_such_page = engine
        .call_err(
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [0, 3] }),
        )
        .await;
    assert_eq!(no_such_page["code"], ErrorCode::InvalidArgument.code());

    // 可见区域不从原点开始的页：CropBox 比 MediaBox 小时取 CropBox，MediaBox 带负坐标时原样给出。
    let boxes = engine.open("struct-mediabox-cropbox.pdf").await;
    let detailed = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": boxes, "pageIds": [1, 3] }),
        )
        .await;
    assert_eq!(
        detailed["pages"],
        json!([
            { "pageId": 1, "index": 1, "width": 200.0, "height": 100.0,
              "fidelity": "pending", "rotate": 0, "cropBox": [50.0, 50.0, 250.0, 150.0] },
            { "pageId": 3, "index": 3, "width": 300.0, "height": 200.0,
              "fidelity": "pending", "rotate": 0, "cropBox": [-150.0, -100.0, 150.0, 100.0] },
        ])
    );
}

/// 瓦片渲染完，事件要马上发出去，不能等读循环的定时器（修复前最坏要等 500 ms）。
#[tokio::test]
async fn tile_ready_event_is_not_held_back_on_an_idle_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let mut worst = Duration::ZERO;
    for i in 0..6u32 {
        // 每次都等上一块完全结束再发下一块，让管道在渲染期间是空闲的。
        let (elapsed, _) = engine.render_tile(doc_id, 4.0, i * 512, 512).await;
        worst = worst.max(elapsed);
    }
    // 修好前空闲管道会卡在约 500 ms 定时器；阈值要低于那个回归，又要容得下 CI 共享机上偏慢的渲染。
    assert!(
        worst < Duration::from_millis(400),
        "从发出 render.tiles 到收到 render.tileReady 最慢 {worst:?}"
    );
}

/// PDFium 线程忙着的时候，心跳照样有应答（《接口协议》第 4 节）。
#[tokio::test]
async fn ping_is_answered_while_pdfium_is_busy() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    engine.open("freight-bl-composite.pdf").await;

    // bench.engine 要在 PDFium 线程上渲染几百块瓦片，足够慢。
    let iterations = 600;
    let bench = engine
        .send(
            method::BENCH_ENGINE,
            json!({ "runs": 1, "iterations": iterations }),
        )
        .await;
    let mut worst = Duration::ZERO;
    for t in 0..5u64 {
        let sent = Instant::now();
        let id = engine.send(method::SESSION_PING, json!({ "t": t })).await;
        let (at, pong) = engine.response(id).await;
        assert_eq!(pong.unwrap()["t"], t);
        worst = worst.max(at.duration_since(sent));
    }
    // 修好前 ping 会排在 PDFium 请求后面，可能数秒无应答；CI 上调度抖动可能到一两百毫秒。
    assert!(
        worst < Duration::from_millis(250),
        "PDFium 忙的时候 ping 最慢 {worst:?}"
    );
    // bench.engine 要是已经结束了，上面的断言就什么也没验证到。
    assert!(
        !engine.has_response(bench),
        "5 次 ping 回来的时候 bench.engine 应该还在跑，否则要加大 iterations"
    );

    let result = engine.response(bench).await.1.unwrap();
    assert_eq!(result["renderTile"]["samples"], iterations);
}

#[tokio::test]
async fn doc_close_forgets_the_document() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    assert_eq!(engine.recovery_docs(), 1);

    let closed = engine
        .call(
            method::DOC_CLOSE,
            json!({ "docId": doc_id, "discard": false }),
        )
        .await;
    assert_eq!(closed, Value::Null);
    assert_eq!(
        engine.recovery_docs(),
        0,
        "关闭后恢复文件里不该再有这份文档"
    );

    let again = engine
        .call_err(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    assert_eq!(again["code"], ErrorCode::InvalidArgument.code());
}

/// 对象的包围盒 `[left, bottom, right, top]`。
fn bbox(object: &Value) -> [f64; 4] {
    let b = object["bbox"].as_array().expect("bbox");
    [0, 1, 2, 3].map(|i| b[i].as_f64().expect("bbox 分量"))
}

fn by_id(objects: &[Value], id: u64) -> &Value {
    objects
        .iter()
        .find(|o| o["id"] == id)
        .unwrap_or_else(|| panic!("对象 {id} 不在列表里"))
}

/// 列对象、点选、变换、删除、改填充色、撤销和重做，都经管道走一遍（《接口协议》6.4、6.5、6.8）。
///
/// 样本用全是 RGB 色块的那一份：它的页面用哪种 PDFium 重写之后对象、画面、颜色空间都不变，所以都允许修改。
/// 布局一样的灰度那一份、有 CMYK 色块的提单样本，默认链接的修补版写得对，也能改；原版 PDFium 会写成 RGB，只能叠加内容，
/// 见下一个用例。
#[tokio::test]
async fn edit_commands_change_the_document_and_can_be_undone() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;

    let objects = engine.objects(doc_id).await;
    let total = objects.len();
    assert_eq!(total, 8);
    for (z, object) in objects.iter().enumerate() {
        assert_eq!(object["z"], z, "按层级从下到上：{object}");
        assert_eq!(object["locked"], false);
        // 这份样本里没有不可见文字、全透明对象和整页白底，每个对象都能在画布上点中。
        assert_eq!(object["pickable"], true, "{object}");
    }
    let tail = engine
        .call(
            method::OBJ_LIST,
            json!({ "docId": doc_id, "pageId": 0, "offset": 5, "limit": 10 }),
        )
        .await;
    assert_eq!(tail.as_array().unwrap()[..], objects[5..]);

    // 取最上面的一个文字对象，在它中心点选。
    let target = objects
        .iter()
        .rev()
        .find(|o| o["kind"] == "text")
        .expect("样本里有文字对象");
    let id = target["id"].as_u64().unwrap();
    let [left, bottom, right, top] = bbox(target);
    let hits = engine
        .call(
            method::OBJ_HIT_TEST,
            json!({
                "docId": doc_id,
                "pageId": 0,
                "point": [(left + right) / 2.0, (bottom + top) / 2.0],
                "mode": "all",
            }),
        )
        .await;
    assert!(
        hits.as_array().unwrap().iter().any(|h| h["id"] == id),
        "{hits}"
    );

    // 右移 5 pt。
    let (version, changed) = engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({
                "docId": doc_id,
                "baseVersion": 0,
                "ids": [id],
                "matrix": [1, 0, 0, 1, 5, 0],
                "clipFollows": true,
            }),
        )
        .await;
    assert_eq!(version, 1);
    // 画面变了的地方：挪之前和挪之后的包围盒合在一起，界面只重画这一块
    let mut changed = changed;
    let area = changed["changes"][0]
        .as_object_mut()
        .and_then(|change| change.remove("area"))
        .expect("doc.changed 带着画面变了的地方");
    let area: Vec<f64> = area
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert!(
        area.iter()
            .zip([left, bottom, right + 5.0, top])
            .all(|(got, want)| (got - want).abs() < 0.6),
        "{area:?}"
    );
    assert_eq!(
        changed,
        json!({
            "docId": doc_id,
            "version": 1,
            "changes": [{ "pageId": 0, "added": [], "removed": [], "modified": [id] }],
            "pagesChanged": false,
        })
    );
    let moved = engine.objects(doc_id).await;
    assert!(
        (bbox(by_id(&moved, id))[0] - left - 5.0).abs() < 0.6,
        "{} -> {}",
        target,
        by_id(&moved, id)
    );

    // 基于旧版本的命令被拒绝，文档不变。
    let stale = engine
        .call_err(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [id] }),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::VersionConflict.code(), "{stale}");
    let ghost = engine
        .call_err(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": [id, 999_999] }),
        )
        .await;
    assert_eq!(ghost["code"], ErrorCode::ObjectNotFound.code(), "{ghost}");
    assert_eq!(engine.objects(doc_id).await.len(), total);

    // 删除，再撤销：对象回到原来的层级，编号不变。
    let (version, changed) = engine
        .edit(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": [id] }),
        )
        .await;
    assert_eq!(version, 2);
    assert_eq!(changed["changes"][0]["removed"], json!([id]));
    assert_eq!(engine.objects(doc_id).await.len(), total - 1);

    let (version, changed) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(version, 3);
    assert_eq!(changed["changes"][0]["added"], json!([id]));
    let restored = engine.objects(doc_id).await;
    assert_eq!(restored.len(), total);
    assert_eq!(by_id(&restored, id)["z"], target["z"]);

    let (version, changed) = engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(
        (version, &changed["changes"][0]["removed"]),
        (4, &json!([id]))
    );
    let (version, _) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(version, 5);

    // 把一个路径对象的填充改成红色。一次给两样、带了不认识的字段要明确拒绝。
    let path = objects
        .iter()
        .find(|o| o["kind"] == "path")
        .expect("样本里有路径对象")["id"]
        .as_u64()
        .unwrap();
    let (version, changed) = engine
        .edit(
            method::EDIT_SET_STYLE,
            json!({
                "docId": doc_id,
                "baseVersion": 5,
                "ids": [path],
                "fill": { "space": "rgb", "components": [1.0, 0.0, 0.0] },
            }),
        )
        .await;
    assert_eq!(version, 6);
    assert_eq!(changed["changes"][0]["modified"], json!([path]));
    for extra in [
        json!({ "lineWidth": 2, "dash": "solid" }),
        json!({ "lineCap": "round" }),
    ] {
        let mut params = json!({ "docId": doc_id, "baseVersion": 6, "ids": [path] });
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let refused = engine.call_err(method::EDIT_SET_STYLE, params).await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{refused}"
        );
    }
    // 新命令清空了重做栈。
    let nothing = engine
        .call_err(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(nothing["code"], ErrorCode::InvalidArgument.code());

    // 之后渲染的瓦片带着当前的文档版本。
    let (_, ready) = engine.render_tile(doc_id, 1.0, 0, 0).await;
    assert_eq!(ready["version"], 6);
}

/// 生成器写不出来的页，修改命令要被拒绝（方案 2.3）：一改，整页的内容流都要重写，没碰过的对象跟着坏。
/// 两份样本在原版 PDFium 上坏的方式不同：带渐变的页重写后渐变对象没了（方案 2.1）；提单样本里有 CMYK 色块和专色印章，
/// 重写后对象都在，但变成了黑色和灰色，要比画面才看得出来。
/// 默认链接的修补版写得对，这些页能正常编辑；换回原版时被拒绝。两种结果这里都接受，不许的是改了一半。
#[tokio::test]
async fn pages_the_generator_cannot_rewrite_refuse_edits() {
    for sample in ["shading-axial.pdf", "freight-bl-composite.pdf"] {
        edits_are_refused_or_applied_but_never_half_done(sample).await;
    }
}

async fn edits_are_refused_or_applied_but_never_half_done(sample: &str) {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open(sample).await;
    let objects = engine.objects(doc_id).await;
    let id = objects[0]["id"].as_u64().unwrap();

    let request = engine
        .send(
            method::EDIT_TRANSFORM,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [id], "matrix": [1, 0, 0, 1, 3, 0] }),
        )
        .await;
    match engine.response(request).await.1 {
        Err(error) => {
            assert_eq!(error["code"], ErrorCode::PageOverlayOnly.code(), "{error}");
            // 版本号没有动：基于第 0 版的命令还是因为同一个原因被拒绝，而不是版本冲突。
            let again = engine
                .call_err(
                    method::EDIT_DELETE,
                    json!({ "docId": doc_id, "baseVersion": 0, "ids": [id] }),
                )
                .await;
            assert_eq!(again["code"], ErrorCode::PageOverlayOnly.code());
        }
        Ok(result) => assert_eq!(result["version"], 1),
    }
    let after = engine.objects(doc_id).await;
    assert_eq!(
        after.iter().map(|o| &o["id"]).collect::<Vec<_>>(),
        objects.iter().map(|o| &o["id"]).collect::<Vec<_>>()
    );
}

/// 组件原型（《接口协议》6.3 的 `comp.place`、`comp.update`）：置入、列出参数、改参数、移动、撤销。
/// 用提单样本：组件是新加的对象，这一页能不能改原有内容（原版 PDFium 上不能，默认链接的修补版上能）都照样能放、能改、能移动。
/// 一张纯色 PNG 的 Base64（`comp.placeImage` 的 `data`）。
fn png_base64(width: u32, height: u32, rgba: [u8; 4]) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(
            &rgba.repeat((width * height) as usize),
            width,
            height,
            ExtendedColorType::Rgba8,
        )
        .unwrap();
    STANDARD.encode(png)
}

#[tokio::test]
async fn images_and_seals_are_placed_and_seal_opacity_is_changed_over_the_pipe() {
    const PT_PER_MM: f64 = 72.0 / 25.4;
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let before = engine.objects(doc_id).await;
    let data = png_base64(60, 30, [200, 30, 10, 255]);
    let find = |objects: &[Value], id: u64| {
        objects
            .iter()
            .find(|object| object["id"] == id)
            .cloned()
            .expect("置入的对象在列表里")
    };
    let close = |value: &Value, expected: f64| {
        value
            .as_f64()
            .is_some_and(|value| (value - expected).abs() < 0.01)
    };

    // 普通图片：没有 kind 时按 image；只留文件名；没有分辨率信息时按 150 dpi 定大小
    let placed = engine
        .call(
            method::COMP_PLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "at": [40, 60],
                "name": "C:\\scans\\photo.png", "data": data,
            }),
        )
        .await;
    let image_id = placed["compId"].as_u64().expect("compId");
    assert_eq!(
        (&placed["version"], &placed["checks"]),
        (&json!(1), &json!([]))
    );
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["changes"][0]["added"], json!([image_id]));
    let image = find(&engine.objects(doc_id).await, image_id);
    assert_eq!(
        (&image["kind"], &image["added"]),
        (&json!("image"), &json!(true))
    );
    let info = &image["image"];
    assert_eq!(
        (
            &info["kind"],
            &info["name"],
            &info["pixelWidth"],
            &info["pixelHeight"]
        ),
        (&json!("image"), &json!("photo.png"), &json!(60), &json!(30)),
        "{image}"
    );
    assert!(
        close(&info["dpi"], 150.0) && info.get("opacity").is_none(),
        "{image}"
    );
    let [left, bottom, right, top] = bbox(&image);
    assert!(
        (left - 40.0).abs() < 0.01
            && (right - left - 28.8).abs() < 0.01
            && (top - bottom - 14.4).abs() < 0.01,
        "{image}"
    );

    // 印章：默认宽 40 mm、高度按比例，不透明度 0.95
    let placed = engine
        .call(
            method::COMP_PLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 1, "pageId": 0, "at": [100, 100],
                "name": "seal.png", "data": data, "kind": "seal",
            }),
        )
        .await;
    let seal_id = placed["compId"].as_u64().expect("compId");
    engine.event(event::DOC_CHANGED).await;
    let seal = find(&engine.objects(doc_id).await, seal_id);
    assert_eq!(seal["image"]["kind"], "seal");
    assert!(close(&seal["image"]["opacity"], 0.95), "{seal}");
    let [left, bottom, right, top] = bbox(&seal);
    assert!(
        (right - left - 40.0 * PT_PER_MM).abs() < 0.01
            && (top - bottom - 20.0 * PT_PER_MM).abs() < 0.01,
        "{seal}"
    );

    // 改印章的不透明度
    let (version, changed) = engine
        .edit(
            method::EDIT_SET_STYLE,
            json!({ "docId": doc_id, "baseVersion": 2, "ids": [seal_id], "opacity": 0.6 }),
        )
        .await;
    assert_eq!(version, 3);
    assert_eq!(changed["changes"][0]["modified"], json!([seal_id]));
    let faded = find(&engine.objects(doc_id).await, seal_id);
    assert!(close(&faded["image"]["opacity"], 0.6), "{faded}");
    assert_eq!(bbox(&faded), bbox(&seal));

    // 普通图片没有不透明度；超出 0.3–1 的不收；一次只改一种样式；不认识的 kind 和坏数据不收
    for (ids, opacity) in [(image_id, 0.6), (seal_id, 0.1)] {
        let refused = engine
            .call_err(
                method::EDIT_SET_STYLE,
                json!({ "docId": doc_id, "baseVersion": 3, "ids": [ids], "opacity": opacity }),
            )
            .await;
        assert_eq!(refused["code"], ErrorCode::CompInvalid.code(), "{refused}");
        assert_eq!(refused["data"]["checks"][0]["key"], "opacity", "{refused}");
    }
    let both = engine
        .call_err(
            method::EDIT_SET_STYLE,
            json!({
                "docId": doc_id, "baseVersion": 3, "ids": [seal_id], "opacity": 0.6,
                "fill": { "space": "rgb", "components": [1, 0, 0] },
            }),
        )
        .await;
    assert_eq!(both["code"], ErrorCode::InvalidArgument.code(), "{both}");
    let unknown = engine
        .call_err(
            method::COMP_PLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 3, "pageId": 0, "at": [10, 10],
                "name": "a.png", "data": data, "kind": "stamp",
            }),
        )
        .await;
    assert_eq!(
        unknown["code"],
        ErrorCode::InvalidArgument.code(),
        "{unknown}"
    );
    let broken = engine
        .call_err(
            method::COMP_PLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 3, "pageId": 0, "at": [10, 10],
                "name": "a.png", "data": "这不是 Base64",
            }),
        )
        .await;
    assert_eq!(broken["code"], ErrorCode::CompInvalid.code(), "{broken}");
    assert_eq!(broken["data"]["checks"][0]["key"], "image", "{broken}");

    // 撤销三步：不透明度、印章、图片
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let restored = find(&engine.objects(doc_id).await, seal_id);
    assert!(close(&restored["image"]["opacity"], 0.95), "{restored}");
    for _ in 0..2 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    assert_eq!(engine.objects(doc_id).await, before);
}

// ---- 骑缝章（`comp.placeSeamSeal`、`edit.delete` 的 `withSeamGroup`）----

/// 前 `pages` 页上各有几个对象。
async fn object_counts(engine: &mut Engine, doc_id: u64, pages: u64) -> Vec<usize> {
    let mut counts = Vec::new();
    for page_id in 0..pages {
        counts.push(objects_of_page(engine, doc_id, page_id).await.len());
    }
    counts
}

/// 发 `comp.placeSeamSeal`，收下随后的 `doc.changed`，返回（应答，事件参数）。
async fn place_seam(engine: &mut Engine, params: Value) -> (Value, Value) {
    let placed = engine.call(method::COMP_PLACE_SEAM_SEAL, params).await;
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["version"], placed["version"], "{changed}");
    (placed, changed)
}

/// 应答里的各页那一片的编号。
fn seam_ids(placed: &Value) -> Vec<u64> {
    placed["compIds"]
        .as_array()
        .expect("compIds")
        .iter()
        .map(|id| id.as_u64().expect("编号"))
        .collect()
}

/// 界面把毫米换成 pt 发过来的样子（f64）。
fn mm_to_pt(mm: f64) -> f64 {
    mm * 72.0 / 25.4
}

/// 新建一份 `pages` 页、每页 `width`×`height` pt 的空白文件，打开，返回 docId。
async fn open_blank(
    engine: &mut Engine,
    dir: &std::path::Path,
    name: &str,
    (width, height): (f64, f64),
    pages: u32,
) -> u64 {
    let path = dir.join(name);
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": width, "height": height, "pages": pages }),
        )
        .await;
    open_path(engine, &path.to_string_lossy()).await
}

/// 骑缝章（《接口协议》6.7 `comp.placeSeamSeal`、6.5 `edit.delete` 的 `withSeamGroup`，见 12.3）：几页一起盖是一步；
/// 每页的分片在 `obj.list`、`obj.hitTest` 里带 `seam`；删一片时可以连同一组的别的片一起删；撤销、重做都是一步。
#[tokio::test]
async fn seam_seals_are_placed_listed_deleted_as_a_group_and_undone_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("seam-e2e");
    let doc_id = open_blank(&mut engine, &dir, "五页.pdf", (200.0, 100.0), 5).await;
    let data = png_base64(60, 30, [200, 30, 10, 255]);
    let width = mm_to_pt(40.0);

    // 五页一起盖，盖在右边：60 像素宽切五条，每条 12 像素；整枚印章 40 mm 宽、20 mm 高
    let (placed, changed) = place_seam(
        &mut engine,
        json!({
            "docId": doc_id, "baseVersion": 0, "pageIds": [0, 1, 2, 3, 4],
            "name": "C:\\seals\\公章.png", "data": data, "edge": "right", "width": width,
        }),
    )
    .await;
    assert_eq!(placed["version"], 1);
    let ids = seam_ids(&placed);
    assert_eq!(ids.len(), 5, "{placed}");
    let group = placed["group"].as_str().expect("group").to_owned();
    assert!(
        !group.is_empty() && group.len() <= 64 && group.is_ascii(),
        "{placed}"
    );
    let changes = changed["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 5, "{changed}");
    for (page, change) in changes.iter().enumerate() {
        assert_eq!(change["pageId"], page, "{changed}");
        assert_eq!(change["added"], json!([ids[page]]), "{changed}");
    }

    // obj.list：每页一个图片印章，`seam` 里 group 一样、index 是页的先后、count 是 5；贴着右边、上下居中
    let (strip_width, strip_height) = (width * 12.0 / 60.0, width * 30.0 / 60.0);
    for page in 0..5_u64 {
        let objects = objects_of_page(&mut engine, doc_id, page).await;
        assert_eq!(objects.len(), 1, "第 {} 页", page + 1);
        let strip = &objects[0];
        assert_eq!(strip["id"], ids[page as usize], "{strip}");
        assert_eq!(
            (&strip["kind"], &strip["added"]),
            (&json!("image"), &json!(true)),
            "{strip}"
        );
        let info = &strip["image"];
        assert_eq!(
            (
                &info["kind"],
                &info["name"],
                &info["pixelWidth"],
                &info["pixelHeight"]
            ),
            (&json!("seal"), &json!("公章.png"), &json!(12), &json!(30)),
            "{strip}"
        );
        assert_close(&info["opacity"], 0.95, "不透明度");
        assert_eq!(
            info["seam"],
            json!({ "group": group, "index": page + 1, "count": 5 }),
            "{strip}"
        );
        let [left, bottom, right, top] = bbox(strip);
        assert!((right - 200.0).abs() < 0.01, "贴着右边：{strip}");
        assert!((right - left - strip_width).abs() < 0.01, "宽：{strip}");
        assert!((top - bottom - strip_height).abs() < 0.01, "高：{strip}");
        assert!(
            (bottom - (100.0 - strip_height) / 2.0).abs() < 0.01,
            "上下居中：{strip}"
        );
    }
    let hits = engine
        .call(
            method::OBJ_HIT_TEST,
            json!({ "docId": doc_id, "pageId": 2, "point": [198.0, 50.0], "mode": "top" }),
        )
        .await;
    assert_eq!(hits[0]["id"], ids[2], "{hits}");
    assert_eq!(hits[0]["image"]["seam"]["index"], 3, "{hits}");
    assert_eq!(object_counts(&mut engine, doc_id, 5).await, [1; 5]);

    // 不带 withSeamGroup（或者给 false）：只删选中的那一片；撤销
    for (version, flag) in [(1, None), (3, Some(false))] {
        let mut params = json!({ "docId": doc_id, "baseVersion": version, "ids": [ids[2]] });
        if let Some(flag) = flag {
            params["withSeamGroup"] = json!(flag);
        }
        let (after, changed) = engine.edit(method::EDIT_DELETE, params).await;
        assert_eq!(after, version + 1);
        let changes = changed["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 1, "只动了第 3 页：{changed}");
        assert_eq!(changes[0]["pageId"], 2, "{changed}");
        assert_eq!(changes[0]["removed"], json!([ids[2]]), "{changed}");
        assert_eq!(object_counts(&mut engine, doc_id, 5).await, [1, 1, 0, 1, 1]);
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
        assert_eq!(object_counts(&mut engine, doc_id, 5).await, [1; 5]);
    }

    // withSeamGroup：选一片，五片都删，是一步；撤销、重做各是一步，编号不变
    let (version, changed) = engine
        .edit(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 5, "ids": [ids[1]], "withSeamGroup": true }),
        )
        .await;
    assert_eq!(version, 6);
    let changes = changed["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 5, "{changed}");
    for (page, change) in changes.iter().enumerate() {
        assert_eq!(change["pageId"], page, "{changed}");
        assert_eq!(change["removed"], json!([ids[page]]), "{changed}");
    }
    assert_eq!(object_counts(&mut engine, doc_id, 5).await, [0; 5]);
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    let labels: Vec<&str> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["盖骑缝章", "删除骑缝章（5 片）"], "{list}");
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    for page in 0..5_u64 {
        let objects = objects_of_page(&mut engine, doc_id, page).await;
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0]["id"], ids[page as usize]);
        assert_eq!(objects[0]["image"]["seam"]["group"], group);
    }
    engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(object_counts(&mut engine, doc_id, 5).await, [0; 5]);

    // 撤销两步：删除、盖章；文档回到一张白纸
    for _ in 0..2 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    assert_eq!(object_counts(&mut engine, doc_id, 5).await, [0; 5]);

    drop(engine);
}

/// 存盘、重开：分片的 `seam` 还在；界面从没载入过别的页，整组删除也找得到那些页上的分片；撤销全回来；
/// 打印前检查、导出模板都照常。
#[tokio::test]
async fn seam_strips_survive_saving_and_are_still_deleted_as_a_group_after_reopening() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("seam-save-e2e");
    let doc_id = open_blank(&mut engine, &dir, "六页.pdf", (200.0, 100.0), 6).await;
    let data = png_base64(60, 30, [200, 30, 10, 255]);

    // 盖在第 2、4、6 页，盖在左边，离页面顶边 10 pt
    let (placed, _) = place_seam(
        &mut engine,
        json!({
            "docId": doc_id, "baseVersion": 0, "pageIds": [1, 3, 5],
            "name": "seal.png", "data": data, "edge": "left", "width": mm_to_pt(40.0), "top": 10.0,
        }),
    )
    .await;
    let group = placed["group"].as_str().unwrap().to_owned();
    let page_one = objects_of_page(&mut engine, doc_id, 1).await;
    let [left, _, _, top] = bbox(&page_one[0]);
    assert!(left.abs() < 0.01, "贴着左边：{}", page_one[0]);
    assert!((top - 90.0).abs() < 0.01, "离顶边 10 pt：{}", page_one[0]);

    // 存回原文件，关掉，再打开：另一个会话，什么都不记得
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let doc_id = open_path(&mut engine, &dir.join("六页.pdf").to_string_lossy()).await;
    assert_eq!(object_counts(&mut engine, doc_id, 1).await, [0]);
    let listed = objects_of_page(&mut engine, doc_id, 3).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0]["image"]["seam"],
        json!({ "group": group, "index": 2, "count": 3 }),
        "{}",
        listed[0]
    );
    assert_eq!(listed[0]["added"], json!(false), "重开之后不是新加的");

    // 打印前检查、导出模板：带着分片照常做
    let checked = engine
        .call(method::PRINT_CHECK, check_params_of_page(doc_id, 1))
        .await;
    assert_eq!(checked["barcodes"], json!([]), "{checked}");
    let template = dir.join("模板.pdf");
    let exported = engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": doc_id, "path": template }),
        )
        .await;
    assert_eq!(exported["pageCount"], 6);
    let template_id = open_path(&mut engine, &template.to_string_lossy()).await;
    let in_template = objects_of_page(&mut engine, template_id, 5).await;
    assert_eq!(in_template.len(), 1, "模板里的第 6 页");
    assert_eq!(
        in_template[0]["image"]["seam"],
        json!({ "group": group, "index": 3, "count": 3 })
    );

    // 只列过第 4 页（pageId 3）的对象，选它的那一片带 withSeamGroup 删：第 2、6 页上的也删了
    let (_, changed) = engine
        .edit(
            method::EDIT_DELETE,
            json!({
                "docId": doc_id, "baseVersion": 0, "ids": [listed[0]["id"]], "withSeamGroup": true,
            }),
        )
        .await;
    let pages: Vec<(u64, usize)> = changed["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|change| {
            (
                change["pageId"].as_u64().unwrap(),
                change["removed"].as_array().unwrap().len(),
            )
        })
        .collect();
    assert_eq!(pages, [(1, 1), (3, 1), (5, 1)], "{changed}");
    assert_eq!(object_counts(&mut engine, doc_id, 6).await, [0; 6]);
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(
        object_counts(&mut engine, doc_id, 6).await,
        [0, 1, 0, 1, 0, 1]
    );
    let back = objects_of_page(&mut engine, doc_id, 5).await;
    assert_eq!(back[0]["image"]["seam"]["group"], group);

    drop(engine);
}

/// 约定里的“报错”表：页数不对、页不存在、版本不对是协议层的错；宽、位置、图片不对是组件参数不合法
/// （`E_COMP_INVALID`，`data.checks[0].key` 是出问题的参数）。每一种都不改文档；刚好 20 mm、100 mm 的宽收。
#[tokio::test]
async fn seam_seal_requests_that_cannot_be_done_are_refused_and_change_nothing() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("seam-bad-e2e");
    let doc_id = open_blank(&mut engine, &dir, "六十页.pdf", (400.0, 300.0), 60).await;
    let data = png_base64(60, 30, [200, 30, 10, 255]);
    let params = |page_ids: Value, width: f64| {
        json!({
            "docId": doc_id, "baseVersion": 0, "pageIds": page_ids,
            "name": "seal.png", "data": data, "width": width,
        })
    };
    let width = mm_to_pt(40.0);

    // 页数：不到 2 页、多于 200 页、有重复
    let too_many: Vec<u32> = (0..201).collect();
    for (what, page_ids) in [
        ("0 页", json!([])),
        ("1 页", json!([0])),
        ("201 页", json!(too_many)),
        ("页重复", json!([3, 4, 3])),
    ] {
        let refused = engine
            .call_err(method::COMP_PLACE_SEAM_SEAL, params(page_ids, width))
            .await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{what}：{refused}"
        );
    }
    // 页不存在、文档不存在：和别的修改命令一样的错误码；版本不对
    let no_page = engine
        .call_err(method::COMP_PLACE_SEAM_SEAL, params(json!([0, 60]), width))
        .await;
    assert_eq!(
        no_page["code"],
        ErrorCode::InvalidArgument.code(),
        "{no_page}"
    );
    let mut missing = params(json!([0, 1]), width);
    missing["docId"] = json!(9999);
    let refused = engine.call_err(method::COMP_PLACE_SEAM_SEAL, missing).await;
    assert_eq!(refused["code"], ErrorCode::InvalidArgument.code());
    let mut stale = params(json!([0, 1]), width);
    stale["baseVersion"] = json!(9);
    let refused = engine.call_err(method::COMP_PLACE_SEAM_SEAL, stale).await;
    assert_eq!(refused["code"], ErrorCode::VersionConflict.code());

    // 组件参数不对：5001，key 是出问题的参数
    let png_of_size = |width: u32, height: u32| png_base64(width, height, [20, 120, 200, 255]);
    let mut cases: Vec<(&str, Value, &str)> = vec![
        ("19.9 mm", params(json!([0, 1, 2]), mm_to_pt(19.9)), "width"),
        (
            "100.1 mm",
            params(json!([0, 1, 2]), mm_to_pt(100.1)),
            "width",
        ),
        ("宽是 0", params(json!([0, 1, 2]), 0.0), "width"),
        ("宽是负数", params(json!([0, 1, 2]), -3.0), "width"),
    ];
    let mut with = |what: &'static str, key: &'static str, name: &str, value: Value| {
        let mut request = params(json!([0, 1, 2]), width);
        request[name] = value;
        cases.push((what, request, key));
    };
    with("top 是负数", "top", "top", json!(-1.0));
    with("印章伸出页面底边", "top", "top", json!(260.0));
    with("不是 Base64", "image", "data", json!("这不是 Base64"));
    with("图片比页数还窄", "src", "data", json!(png_of_size(2, 2)));
    let mut crowded = params(json!((0..50).collect::<Vec<u32>>()), mm_to_pt(20.0));
    crowded["data"] = json!(png_of_size(100, 50));
    cases.push(("每一条不到 0.5 mm", crowded, "pages"));
    let mut tall = params(json!([0, 1, 2]), mm_to_pt(100.0));
    tall["data"] = json!(png_of_size(30, 120));
    cases.push(("省略 top 时印章比页面还高", tall, "width"));
    for (what, request, key) in cases {
        let refused = engine.call_err(method::COMP_PLACE_SEAM_SEAL, request).await;
        assert_eq!(
            refused["code"],
            ErrorCode::CompInvalid.code(),
            "{what}：{refused}"
        );
        assert_eq!(
            refused["data"]["checks"][0]["key"], key,
            "{what}：{refused}"
        );
    }
    // 一样也没动：没有对象、没有历史、版本还是 0
    assert_eq!(object_counts(&mut engine, doc_id, 60).await, [0; 60]);
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(list["entries"], json!([]), "{list}");

    // 刚好 20 mm、100 mm 的宽收（界面发的是 f64 换算出来的数，不能被误拒）；版本接着往上
    for (version, mm, pages) in [(0, 20.0, [0, 1]), (1, 100.0, [2, 3])] {
        let mut request = params(json!(pages), mm_to_pt(mm));
        request["baseVersion"] = json!(version);
        let (placed, _) = place_seam(&mut engine, request).await;
        assert_eq!(placed["version"], version + 1, "{mm} mm：{placed}");
    }
    assert_eq!(object_counts(&mut engine, doc_id, 5).await, [1, 1, 1, 1, 0]);

    drop(engine);
}

/// 一次最多盖的页数，引擎和协议里的常量是同一个数。
#[test]
fn the_seam_page_limit_is_the_same_in_the_engine_and_the_protocol() {
    assert_eq!(
        magpdf_engine::edit::SEAM_MAX_PAGES,
        magpdf_ipc::messages::SEAM_SEAL_MAX_PAGES
    );
}

// ---- 拆开内容组（`edit.explodeForm`，《接口协议》12.3）----

/// 内容组测试页（200×200 pt）的内容：灰块在内容组下面，黑块压在内容组上面，内容组画在 (20, 20)。
/// 开头把填充色、描边色都明着设成 RGB：原版 PDFium 重写内容流时会把没设过的默认灰色写成 RGB，
/// 这一页就会因为“颜色空间变了”不让改。默认链接的修补版没有这个问题，明着设是让两种 PDFium 上都能改。
const FORM_PAGE: &str = "0 0 0 rg 0 0 0 RG 0.5 0.5 0.5 rg 15 15 60 40 re f \
                         q 1 0 0 1 20 20 cm /Fm1 Do Q 0 0 0 rg 40 30 30 30 re f";

/// 内容组里的三个色块：红、蓝、绿，颜色都明着写成 RGB。
const FORM_BLOCKS: &str =
    "1 0 0 rg 0 0 40 20 re f 0 0 1 rg 50 10 40 30 re f 0 0.6 0 rg 10 40 30 20 re f";

/// 一页（200×200 pt）、一个内容组（`/Fm1`，BBox `[0 0 100 100]`）的 PDF，写到 `dir` 下，返回路径。
fn write_form_pdf(dir: &std::path::Path, name: &str, page: &str, form: &str) -> String {
    write_form_pages(dir, name, page, form, 1)
}

/// 同上，但有两页，共用同一条内容流（4 号对象）：改一页另一页跟着变，所以原有内容不让改，和用哪种 PDFium 无关。
fn write_shared_content_pdf(dir: &std::path::Path, name: &str, page: &str, form: &str) -> String {
    write_form_pages(dir, name, page, form, 2)
}

/// `pages` 页，每页的 `/Contents` 都指到同一条内容流。
fn write_form_pages(
    dir: &std::path::Path,
    name: &str,
    page: &str,
    form: &str,
    pages: usize,
) -> String {
    let page_dict = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
                     /Resources << /XObject << /Fm1 5 0 R >> >> >>";
    // 第一页是 3 号对象，后面的页从 6 号起
    let kids: Vec<String> = (0..pages)
        .map(|i| format!("{} 0 R", if i == 0 { 3 } else { 5 + i }))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            kids.join(" ")
        ),
        page_dict.to_owned(),
        format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << >> /Length {} >>\n\
             stream\n{form}\nendstream",
            form.len()
        ),
    ];
    objects.extend((1..pages).map(|_| page_dict.to_owned()));
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    let path = dir.join(name);
    std::fs::write(&path, out).unwrap();
    path.to_string_lossy().into_owned()
}

/// 发 `edit.explodeForm`，收下随后的 `doc.changed`，返回（应答，事件参数）。
async fn explode_form(engine: &mut Engine, params: Value) -> (Value, Value) {
    let exploded = engine.call(method::EDIT_EXPLODE_FORM, params).await;
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["version"], exploded["version"], "{changed}");
    (exploded, changed)
}

/// 发 `edit.explodeForm`，它应该被拒绝：返回错误。同时看文档没变（版本、对象列表原样）、没有推送 `doc.changed`。
async fn explode_refused(engine: &mut Engine, doc_id: u64, version: u64, id: u64) -> Value {
    let objects = engine.objects(doc_id).await;
    let error = engine
        .call_err(
            method::EDIT_EXPLODE_FORM,
            json!({ "docId": doc_id, "baseVersion": version, "id": id }),
        )
        .await;
    assert!(
        !engine
            .events
            .iter()
            .any(|(_, name, _)| name == event::DOC_CHANGED),
        "拒绝了就不该推送 doc.changed：{error}"
    );
    assert_eq!(
        engine.objects(doc_id).await,
        objects,
        "拒绝之后对象列表要原样：{error}"
    );
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], version, "{error}");
    error
}

/// 第 0 页在 1 倍缩放下的瓦片（BGRA，页面占着左上角 200×200 像素，别处是白纸）。
async fn page_tile(engine: &mut Engine, region: &shm::MappedRegion, doc_id: u64) -> Vec<u8> {
    let (_, ready) = engine.render_tile(doc_id, 1.0, 0, 0).await;
    let slot = u32::try_from(ready["slot"].as_u64().unwrap()).unwrap();
    let generation = u32::try_from(ready["generation"].as_u64().unwrap()).unwrap();
    region.read_tile(slot, generation).unwrap()
}

/// 瓦片里某个像素的 BGRA。
fn pixel_at(tile: &[u8], (x, y): (usize, usize)) -> [u8; 4] {
    let at = (y * shm::TILE_SIZE as usize + x) * 4;
    [tile[at], tile[at + 1], tile[at + 2], tile[at + 3]]
}

/// 内容组测试页上的几个点（1 倍缩放下的像素）：红、蓝、绿块的中心，黑块压在红块上的那一小块，灰块露在外面的角。
const RED_AT: (usize, usize) = (25, 175);
const BLUE_AT: (usize, usize) = (90, 155);
const GREEN_AT: (usize, usize) = (45, 130);
const BLACK_ON_RED_AT: (usize, usize) = (50, 165);
const GRAY_AT: (usize, usize) = (17, 183);
const NOTHING: [u8; 4] = [0, 0, 0, 0];

fn assert_pixel(tile: &[u8], at: (usize, usize), bgra: [u8; 4], what: &str) {
    let got = pixel_at(tile, at);
    assert!(
        got.iter().zip(bgra).all(|(a, b)| a.abs_diff(b) <= 2),
        "{what}：{at:?} 应该是 {bgra:?}，实际是 {got:?}"
    );
}

/// 拆开内容组（《接口协议》12.3 `edit.explodeForm`）：里面的对象变成页面上单独的对象，放在内容组原来的层级位置，
/// 画面一样；是一步修改：`doc.changed` 里内容组是 `removed`，拆出来的是 `added`。拆出来的和别的对象一样能分层渲染、
/// 能变换。撤销之后内容组回来、编号不变，重做之后拆出来的还是原来那几个编号；存盘重开之后画面一样、里面是单独的对象。
#[tokio::test]
async fn a_form_is_exploded_over_the_pipe_and_undone_redone_and_saved() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("explode-e2e");
    let file = write_form_pdf(&dir, "内容组.pdf", FORM_PAGE, FORM_BLOCKS);
    let doc_id = open_path(&mut engine, &file).await;
    let region = shm::open(&engine.session).unwrap();

    let ids_of = |objects: &[Value]| -> Vec<u64> {
        objects.iter().map(|o| o["id"].as_u64().unwrap()).collect()
    };
    let kinds_of = |objects: &[Value]| -> Vec<String> {
        objects
            .iter()
            .map(|o| o["kind"].as_str().unwrap().to_owned())
            .collect()
    };
    let before = engine.objects(doc_id).await;
    assert_eq!(kinds_of(&before), ["path", "form", "path"]);
    let (gray, form, black) = (
        before[0]["id"].as_u64().unwrap(),
        before[1]["id"].as_u64().unwrap(),
        before[2]["id"].as_u64().unwrap(),
    );
    let whole = page_tile(&mut engine, &region, doc_id).await;
    assert_pixel(&whole, RED_AT, [0, 0, 255, 255], "红块");
    assert_pixel(&whole, BLUE_AT, [255, 0, 0, 255], "蓝块");
    assert_pixel(&whole, GREEN_AT, [0, 153, 0, 255], "绿块");
    assert_pixel(&whole, BLACK_ON_RED_AT, [0, 0, 0, 255], "黑块压在红块上");
    assert_pixel(&whole, GRAY_AT, [127, 127, 127, 255], "灰块");

    // 拆开：三个对象从内容组原来的位置（灰块和黑块之间）出来，从下到上是红、蓝、绿
    let (exploded, changed) = explode_form(
        &mut engine,
        json!({ "docId": doc_id, "baseVersion": 0, "id": form }),
    )
    .await;
    assert_eq!(exploded["version"], 1, "{exploded}");
    let ids: Vec<u64> = exploded["ids"]
        .as_array()
        .expect("ids")
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();
    assert_eq!(ids.len(), 3, "{exploded}");
    assert!(!ids.contains(&form), "拆出来的是新编号：{exploded}");
    let mut changed = changed;
    let area = changed["changes"][0]
        .as_object_mut()
        .and_then(|change| change.remove("area"))
        .expect("doc.changed 带着画面变了的地方");
    assert_eq!(area.as_array().map(Vec::len), Some(4), "{area}");
    assert_eq!(
        changed,
        json!({
            "docId": doc_id,
            "version": 1,
            "changes": [{
                "pageId": 0, "added": ids, "removed": [form], "modified": [],
            }],
            "pagesChanged": false,
        })
    );
    let exploded_list = engine.objects(doc_id).await;
    assert_eq!(kinds_of(&exploded_list), ["path"; 5]);
    assert_eq!(
        ids_of(&exploded_list),
        [vec![gray], ids.clone(), vec![black]].concat(),
        "层级：灰块、红、蓝、绿、黑块"
    );
    for (z, object) in exploded_list.iter().enumerate() {
        assert_eq!(object["z"], z, "{object}");
    }
    // 位置对：红块 (20, 20)–(60, 40)，页面内容组在 (20, 20)
    let [left, bottom, right, top] = bbox(&exploded_list[1]);
    assert!(
        (left - 20.0).abs() < 0.6
            && (bottom - 20.0).abs() < 0.6
            && (right - 60.0).abs() < 0.6
            && (top - 40.0).abs() < 0.6,
        "{}",
        exploded_list[1]
    );
    let after = page_tile(&mut engine, &region, doc_id).await;
    assert!(after == whole, "拆开前后的画面不一样");

    // 拆出来的对象和别的对象一样：能只画它一层（拖动预览），能单独挪
    let (_, ready) = engine
        .render_tile_of(
            doc_id,
            1.0,
            (0, 0),
            Some(json!({ "mode": "only", "objectIds": [ids[1]] })),
        )
        .await;
    let slot = u32::try_from(ready["slot"].as_u64().unwrap()).unwrap();
    let generation = u32::try_from(ready["generation"].as_u64().unwrap()).unwrap();
    let only_blue = region.read_tile(slot, generation).unwrap();
    assert_pixel(&only_blue, BLUE_AT, [255, 0, 0, 255], "只画蓝块");
    assert_eq!(pixel_at(&only_blue, RED_AT), NOTHING);
    assert_eq!(pixel_at(&only_blue, GREEN_AT), NOTHING);
    let (version, changed) = engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({
                "docId": doc_id, "baseVersion": 1, "ids": [ids[0]],
                "matrix": [1, 0, 0, 1, 100, 0], "clipFollows": true,
            }),
        )
        .await;
    assert_eq!(version, 2);
    assert_eq!(changed["changes"][0]["modified"], json!([ids[0]]));
    let moved = page_tile(&mut engine, &region, doc_id).await;
    assert_pixel(&moved, RED_AT, [127, 127, 127, 255], "红块挪走之后露出灰块");
    assert_pixel(&moved, (140, 170), [0, 0, 255, 255], "红块在新的位置");
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert!(page_tile(&mut engine, &region, doc_id).await == whole);

    // 撤销拆开：内容组回来，还是原来的编号、原来的位置
    let (version, changed) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(version, 4);
    assert_eq!(
        changed["changes"][0]["added"],
        json!([form]),
        "内容组回来：{changed}"
    );
    assert_eq!(changed["changes"][0]["removed"], json!(ids), "{changed}");
    let undone = engine.objects(doc_id).await;
    assert_eq!(kinds_of(&undone), ["path", "form", "path"]);
    assert_eq!(ids_of(&undone), [gray, form, black]);
    assert!(page_tile(&mut engine, &region, doc_id).await == whole);

    // 重做：拆出来的还是原来那几个编号
    let (version, changed) = engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(version, 5);
    assert_eq!(changed["changes"][0]["added"], json!(ids), "{changed}");
    assert_eq!(changed["changes"][0]["removed"], json!([form]), "{changed}");
    assert_eq!(
        ids_of(&engine.objects(doc_id).await),
        [vec![gray], ids.clone(), vec![black]].concat()
    );
    assert!(page_tile(&mut engine, &region, doc_id).await == whole);
    // 历史记录里拆开是一步：第 1 步，现在生效；它后面那步（挪红块）是撤销了的
    let history = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(history["current"], 1, "{history}");
    let entries = history["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{history}");
    assert_eq!(entries[0]["label"], "拆开内容组", "{history}");

    // 存盘、重开：里面是单独的对象，画面和拆开之前一样
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let doc_id = open_path(&mut engine, &file).await;
    let reopened = engine.objects(doc_id).await;
    assert_eq!(kinds_of(&reopened), ["path"; 5], "重开之后没有内容组了");
    assert!(
        page_tile(&mut engine, &region, doc_id).await == whole,
        "存盘重开之后的画面和拆开前不一样"
    );

    drop(engine);
}

/// 拆不开的内容组：拆开会让画面走样的（外面套着剪切）、空的、太大的、组件，还有对象不是内容组、不存在、版本过期、
/// 页面本来就不让改：各报各的错，文档都没变，也不推送 `doc.changed`。
#[tokio::test]
async fn a_form_that_cannot_be_exploded_is_refused_and_the_document_does_not_change() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("explode-bad-e2e");
    let form_id = |objects: &[Value]| -> u64 {
        objects
            .iter()
            .find(|o| o["kind"] == "form")
            .expect("有内容组")["id"]
            .as_u64()
            .unwrap()
    };
    let refused_message =
        |error: &Value| -> String { error["message"].as_str().unwrap().to_owned() };

    // 外面套着剪切，而且真的裁掉了一块：剪切是内容组对象自己的，拆下来就没了，露出原来看不见的部分
    let clipped_page = "0 0 0 rg 0 0 0 RG 0.5 0.5 0.5 rg 15 15 60 40 re f \
                        q 10 5 80 80 re W n 1 0 0 1 20 20 cm /Fm1 Do Q 0 0 0 rg 40 30 30 30 re f";
    let file = write_form_pdf(&dir, "套着剪切.pdf", clipped_page, FORM_BLOCKS);
    let doc_id = open_path(&mut engine, &file).await;
    let objects = engine.objects(doc_id).await;
    let error = explode_refused(&mut engine, doc_id, 0, form_id(&objects)).await;
    assert_eq!(
        error["code"],
        ErrorCode::FormNotExplodable.code(),
        "{error}"
    );
    let message = refused_message(&error);
    assert!(
        message.starts_with("拆开后外观会变，不能拆开这个内容组") && message.contains("剪切"),
        "{error}"
    );

    // 空的
    let file = write_form_pdf(&dir, "空.pdf", FORM_PAGE, "");
    let doc_id = open_path(&mut engine, &file).await;
    let objects = engine.objects(doc_id).await;
    let error = explode_refused(&mut engine, doc_id, 0, form_id(&objects)).await;
    assert_eq!(
        error["code"],
        ErrorCode::FormNotExplodable.code(),
        "{error}"
    );
    assert_eq!(refused_message(&error), "这个内容组是空的");

    // 太大：比上限多一个对象
    let too_many = magpdf_ipc::messages::FORM_EXPLODE_MAX_OBJECTS + 1;
    let content = "0 0 1 rg 0 0 1 1 re f ".repeat(too_many);
    let file = write_form_pdf(&dir, "太多.pdf", FORM_PAGE, &content);
    let doc_id = open_path(&mut engine, &file).await;
    let objects = engine.objects(doc_id).await;
    let error = explode_refused(&mut engine, doc_id, 0, form_id(&objects)).await;
    assert_eq!(
        error["code"],
        ErrorCode::FormNotExplodable.code(),
        "{error}"
    );
    assert_eq!(
        refused_message(&error),
        format!("这个内容组里有 {too_many} 个对象，太多了，不能拆开")
    );

    // 能拆的那一份上：不是内容组的对象、不存在的对象、过期的版本、组件
    let file = write_form_pdf(&dir, "内容组.pdf", FORM_PAGE, FORM_BLOCKS);
    let doc_id = open_path(&mut engine, &file).await;
    let objects = engine.objects(doc_id).await;
    let error = explode_refused(&mut engine, doc_id, 0, objects[0]["id"].as_u64().unwrap()).await;
    assert_eq!(error["code"], ErrorCode::InvalidArgument.code(), "{error}");
    assert_eq!(refused_message(&error), "这个对象不是内容组");
    let error = explode_refused(&mut engine, doc_id, 0, 999_999).await;
    assert_eq!(error["code"], ErrorCode::ObjectNotFound.code(), "{error}");
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": {}, "at": [100, 190],
            }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;
    let comp = placed["compId"].as_u64().unwrap();
    let error = explode_refused(&mut engine, doc_id, 1, comp).await;
    assert_eq!(
        error["code"],
        ErrorCode::FormNotExplodable.code(),
        "{error}"
    );
    assert_eq!(
        refused_message(&error),
        "这是一个组件，请在属性面板里改它的参数"
    );
    let stale = engine
        .call_err(
            method::EDIT_EXPLODE_FORM,
            json!({ "docId": doc_id, "baseVersion": 0, "id": form_id(&objects) }),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::VersionConflict.code(), "{stale}");
    // 多了不认识的字段：参数不合法，不是拆开失败
    let extra = engine
        .call_err(
            method::EDIT_EXPLODE_FORM,
            json!({ "docId": doc_id, "baseVersion": 1, "id": form_id(&objects), "all": true }),
        )
        .await;
    assert_eq!(extra["code"], ErrorCode::InvalidArgument.code(), "{extra}");
    // 都被拒绝之后，那份文档照常能拆
    let (exploded, _) = explode_form(
        &mut engine,
        json!({ "docId": doc_id, "baseVersion": 1, "id": form_id(&objects) }),
    )
    .await;
    assert_eq!(exploded["version"], 2);
    assert_eq!(exploded["ids"].as_array().map(Vec::len), Some(3));

    // 页面本来就不让改：两页共用一条内容流，改一页另一页跟着变。和别的修改命令一个说法
    let file = write_shared_content_pdf(&dir, "共用内容流.pdf", FORM_PAGE, FORM_BLOCKS);
    let doc_id = open_path(&mut engine, &file).await;
    let objects = engine.objects(doc_id).await;
    let error = explode_refused(&mut engine, doc_id, 0, form_id(&objects)).await;
    assert_eq!(error["code"], ErrorCode::PageOverlayOnly.code(), "{error}");
    let delete = engine
        .call_err(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [objects[0]["id"]] }),
        )
        .await;
    assert_eq!(delete["code"], error["code"], "{delete}");

    drop(engine);
}

/// 内容组里最多让拆多少个对象，引擎和协议里的常量是同一个数。
#[test]
fn the_form_explode_limit_is_the_same_in_the_engine_and_the_protocol() {
    assert_eq!(
        magpdf_engine::edit::FORM_EXPLODE_MAX_OBJECTS,
        magpdf_ipc::messages::FORM_EXPLODE_MAX_OBJECTS
    );
}

/// 量时间（`cargo test --release -p magpdf-engine-proc --test e2e seam_seal_timing -- --ignored --nocapture`）：
/// 五百页的文档，200 页一次盖完，存盘重开，选一片带 `withSeamGroup` 删（要扫页找分片、要给 200 页做保真校验），
/// 撤销。用时打出来，不断言快慢。
#[tokio::test]
#[ignore = "只量时间"]
async fn seam_seal_timing_over_the_pipe() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("seam-perf-e2e");
    let doc_id = open_blank(&mut engine, &dir, "五百页.pdf", (595.0, 842.0), 500).await;
    // 600×600 的透明印章，每个像素都不一样
    let mut seed = 12345_u32;
    let stamp = image::RgbaImage::from_fn(600, 600, |x, y| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let [a, b, c, _] = seed.to_le_bytes();
        let ring = ((f64::from(x) - 300.0).hypot(f64::from(y) - 300.0) - 250.0).abs() < 20.0;
        image::Rgba([a, b, c, if ring { 255 } else { 0 }])
    });
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(stamp.as_raw(), 600, 600, ExtendedColorType::Rgba8)
        .unwrap();
    let data = STANDARD.encode(&png);
    println!("印章 PNG {} 字节", png.len());

    let pages: Vec<u32> = (300..500).collect();
    let started = Instant::now();
    let (placed, _) = place_seam(
        &mut engine,
        json!({
            "docId": doc_id, "baseVersion": 0, "pageIds": pages,
            "name": "seal.png", "data": data, "width": mm_to_pt(100.0), "top": 100.0,
        }),
    )
    .await;
    println!(
        "200 页一次盖完（含应答和 doc.changed）：{:.2?}",
        started.elapsed()
    );
    let ids = seam_ids(&placed);

    let started = Instant::now();
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    println!("500 页的文档存盘：{:.2?}", started.elapsed());
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let path = dir.join("五百页.pdf");
    println!("文件 {} 字节", std::fs::metadata(&path).unwrap().len());
    let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
    let listed = objects_of_page(&mut engine, doc_id, 400).await;
    assert_eq!(listed.len(), 1);

    let started = Instant::now();
    let (version, changed) = engine
        .edit(
            method::EDIT_DELETE,
            json!({
                "docId": doc_id, "baseVersion": 0, "ids": [listed[0]["id"]], "withSeamGroup": true,
            }),
        )
        .await;
    println!(
        "withSeamGroup 删 200 片（重开之后，含找分片和保真校验）：{:.2?}",
        started.elapsed()
    );
    assert_eq!(version, 1);
    assert_eq!(changed["changes"].as_array().unwrap().len(), ids.len());
    let started = Instant::now();
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    println!("撤销：{:.2?}", started.elapsed());
    drop(engine);
}

#[tokio::test]
async fn components_are_placed_listed_updated_and_undone_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let before = engine.objects(doc_id).await;

    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": {}, "at": [100, 700],
            }),
        )
        .await;
    let comp_id = placed["compId"].as_u64().expect("compId");
    assert_eq!(
        (&placed["version"], &placed["checks"]),
        (&json!(1), &json!([]))
    );
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(
        changed["changes"][0]["added"],
        json!([comp_id]),
        "{changed}"
    );

    let objects = engine.objects(doc_id).await;
    assert_eq!(objects.len(), before.len() + 1);
    let component = objects.last().unwrap();
    assert_eq!(component["id"], comp_id);
    assert_eq!(component["kind"], "path");
    assert_eq!(component["pickable"], true);
    assert_eq!(component["added"], true);
    assert!(before.iter().all(|o| o["added"] == false));
    assert_eq!(
        component["comp"],
        json!({ "type": "code128", "params": {
            "content": "SAMPLE-0001", "size": 36.0, "extra": { "showText": false },
        } })
    );
    let [left, _, _, top] = bbox(component);
    assert!(
        (left - 100.0).abs() < 0.01 && (top - 700.0).abs() < 0.01,
        "{component}"
    );
    assert!(
        before.iter().all(|o| o.get("comp").is_none()),
        "原有对象不是组件"
    );

    // 只给内容：条高沿用原来的
    let (version, changed) = engine
        .edit(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 1, "compId": comp_id, "params": { "content": "BL-0042" } }),
        )
        .await;
    assert_eq!(version, 2);
    assert_eq!(changed["changes"][0]["modified"], json!([comp_id]));
    let updated = engine.objects(doc_id).await;
    assert_eq!(
        by_id(&updated, comp_id)["comp"]["params"],
        json!({ "content": "BL-0042", "size": 36.0, "extra": { "showText": false } })
    );

    let (version, _) = engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({ "docId": doc_id, "baseVersion": 2, "ids": [comp_id], "matrix": [1, 0, 0, 1, 10, -10] }),
        )
        .await;
    assert_eq!(version, 3);

    // 参数不合法：E_COMP_INVALID，data.checks 标出是哪个参数
    let invalid = engine
        .call_err(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 3, "compId": comp_id, "params": { "content": "提单号" } }),
        )
        .await;
    assert_eq!(invalid["code"], ErrorCode::CompInvalid.code(), "{invalid}");
    assert_eq!(invalid["data"]["checks"][0]["key"], "content", "{invalid}");
    assert_eq!(invalid["data"]["checks"][0]["severity"], "error");
    let original = before[0]["id"].as_u64().unwrap();
    let not_component = engine
        .call_err(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 3, "compId": original, "params": { "size": 20 } }),
        )
        .await;
    assert_eq!(not_component["code"], ErrorCode::InvalidArgument.code());
    let unknown = engine
        .call_err(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 3, "pageId": 0,
                "type": "seal", "params": {}, "at": [100, 700],
            }),
        )
        .await;
    assert_eq!(unknown["code"], ErrorCode::InvalidArgument.code());

    // 撤销三步：移动、改参数、置入
    for version in 4..=6 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
        assert_eq!(
            engine.objects(doc_id).await.len(),
            before.len() + usize::from(version < 6)
        );
    }
    let restored = engine.objects(doc_id).await;
    assert_eq!(restored, before);
}

/// 货代编号组件的特有参数在 `extra` 里：置入时给几项，列出时每一项都给出现在的值；改的时候只给要改的，
/// 其余不动；这种组件没有的键、格式不对的编号报 `E_COMP_INVALID`。
#[tokio::test]
async fn freight_component_extras_travel_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "container",
                "params": { "content": "csqu 305438 3", "extra": { "sealNo": "ML1234567" } },
                "at": [100, 700],
            }),
        )
        .await;
    let comp_id = placed["compId"].as_u64().unwrap();
    engine.event(event::DOC_CHANGED).await;
    let objects = engine.objects(doc_id).await;
    let component = by_id(&objects, comp_id);
    assert_eq!(component["kind"], "form");
    let params = &component["comp"]["params"];
    assert_eq!(component["comp"]["type"], "container");
    assert_eq!(params["content"], "csqu 305438 3");
    assert_eq!(params["color"], "#000000");
    let extra = &params["extra"];
    assert_eq!(
        (
            &extra["sealNo"],
            &extra["sizeType"],
            &extra["showIsoCode"],
            &extra["layout"],
            &extra["barcode"]
        ),
        (
            &json!("ML1234567"),
            &json!("40HQ"),
            &json!(false),
            &json!("labeled"),
            &json!("none")
        ),
        "{params}"
    );
    assert!((extra["barHeight"].as_f64().unwrap() - 10.0 * 72.0 / 25.4).abs() < 1e-3);

    engine
        .edit(
            method::COMP_UPDATE,
            json!({
                "docId": doc_id, "baseVersion": 1, "compId": comp_id,
                "params": { "extra": { "layout": "stacked", "barcode": "code128" } },
            }),
        )
        .await;
    let updated = engine.objects(doc_id).await;
    let extra = &by_id(&updated, comp_id)["comp"]["params"]["extra"];
    assert_eq!(
        (&extra["sealNo"], &extra["layout"], &extra["barcode"]),
        (&json!("ML1234567"), &json!("stacked"), &json!("code128")),
        "{extra}"
    );

    for (params, key) in [
        (json!({ "extra": { "display": "dash" } }), "extra"),
        (json!({ "extra": { "sealNo": "AB1" } }), "extra.sealNo"),
        (json!({ "content": "CSQX3054383" }), "content"),
    ] {
        let invalid = engine
            .call_err(
                method::COMP_UPDATE,
                json!({ "docId": doc_id, "baseVersion": 2, "compId": comp_id, "params": params }),
            )
            .await;
        assert_eq!(invalid["code"], ErrorCode::CompInvalid.code(), "{invalid}");
        assert_eq!(invalid["data"]["checks"][0]["key"], key, "{invalid}");
    }

    // 校验位不对照样生成
    let awb = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 2, "pageId": 0, "type": "awb",
                "params": { "content": "999-1234 5670" }, "at": [100, 600],
            }),
        )
        .await;
    assert_eq!(awb["version"], 3);
    engine.event(event::DOC_CHANGED).await;
    let objects = engine.objects(doc_id).await;
    let extra = &by_id(&objects, awb["compId"].as_u64().unwrap())["comp"]["params"]["extra"];
    assert_eq!(
        (&extra["label"], &extra["display"]),
        (&json!("MAWB NO."), &json!("dashSpace"))
    );

    // 大写数量与金额：只给类型，其余按默认值；金额写成数量的格式报错
    let words = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 3, "pageId": 0, "type": "amountwords",
                "params": { "content": "16,409.02", "extra": { "mode": "amountCny" } }, "at": [100, 500],
            }),
        )
        .await;
    assert_eq!(words["version"], 4);
    engine.event(event::DOC_CHANGED).await;
    let objects = engine.objects(doc_id).await;
    let words_id = words["compId"].as_u64().unwrap();
    let extra = &by_id(&objects, words_id)["comp"]["params"]["extra"];
    assert_eq!(
        (&extra["mode"], &extra["cnyEnding"], &extra["maxWidth"]),
        (&json!("amountCny"), &json!("整"), &json!(0.0)),
        "{extra}"
    );
    let invalid = engine
        .call_err(
            method::COMP_UPDATE,
            json!({
                "docId": doc_id, "baseVersion": 4, "compId": words_id,
                "params": { "extra": { "mode": "qtyEn" } },
            }),
        )
        .await;
    assert_eq!(invalid["data"]["checks"][0]["key"], "content", "{invalid}");
}

/// 改原有文字（《接口协议》6.4 `obj.get` 的文字详情，原型的 `edit.setText`）：读出文字、改、换字体、出错、撤销。
#[tokio::test]
async fn existing_text_is_read_changed_and_undone_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let objects = engine.objects(doc_id).await;
    let text_id = objects
        .iter()
        .find(|o| o["kind"] == "text")
        .and_then(|o| o["id"].as_u64())
        .expect("样本里有文字");

    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "text", "params": { "content": "Label" }, "at": [10, 50],
            }),
        )
        .await;
    let comp_id = placed["compId"].as_u64().unwrap();
    engine.event(event::DOC_CHANGED).await;

    let details = engine
        .call(
            method::OBJ_GET,
            json!({ "docId": doc_id, "ids": [text_id, comp_id], "detail": "text" }),
        )
        .await;
    let original = details[0]["text"]["content"].as_str().unwrap().to_owned();
    assert!(!original.is_empty(), "{details}");
    assert_eq!(details[0]["id"], text_id);
    assert_eq!(
        (&details[0]["text"]["font"], &details[0]["text"]["editable"]),
        (&json!("Helvetica"), &json!(true)),
        "{details}"
    );
    assert_eq!(
        details[1],
        json!({ "id": comp_id }),
        "文本组件按组件改参数，不给文字详情"
    );

    let result = engine
        .call(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 1, "id": text_id, "text": "MagPDF 123" }),
        )
        .await;
    assert_eq!(
        result,
        json!({
            "version": 2, "tier": 1, "fontReplaced": false, "font": "Helvetica",
            "ids": [text_id],
        })
    );
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["changes"][0]["modified"], json!([text_id]));
    let read_back = engine
        .call(
            method::OBJ_GET,
            json!({ "docId": doc_id, "ids": [text_id], "detail": "text" }),
        )
        .await;
    assert_eq!(read_back[0]["text"]["content"], "MagPDF 123");

    let empty = engine
        .call_err(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 2, "id": text_id, "text": "" }),
        )
        .await;
    assert_eq!(empty["code"], ErrorCode::TextNotEditable.code(), "{empty}");
    assert_eq!(
        empty["message"], "文字不能是空的",
        "原因放在 message 里，界面直接显示"
    );
    let component = engine
        .call_err(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 2, "id": comp_id, "text": "X" }),
        )
        .await;
    assert_eq!(component["code"], ErrorCode::InvalidArgument.code());
    let stale = engine
        .call_err(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 1, "id": text_id, "text": "X" }),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::VersionConflict.code());

    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let undone = engine
        .call(
            method::OBJ_GET,
            json!({ "docId": doc_id, "ids": [text_id], "detail": "text" }),
        )
        .await;
    assert_eq!(undone[0]["text"]["content"], json!(original));
}

/// 一页三个词、三个文字对象（Courier 10 号，词和词隔一个字宽、文件里没有空格字符），拼成一份最简单的 PDF。
fn three_words_pdf() -> Vec<u8> {
    let stream = "BT /F1 10 Tf 1 0 0 1 20 50 Tm (Hello) Tj ET \
                  BT /F1 10 Tf 1 0 0 1 56 50 Tm (World) Tj ET \
                  BT /F1 10 Tf 1 0 0 1 92 50 Tm (Foo) Tj ET";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 100] \
         /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_owned(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

/// 按整行改字（《接口协议》`text.line`、`edit.setText` 的 `scope`）：读一行、整行改、撤销；参数和对象不对时的错误码。
#[tokio::test]
async fn a_line_of_text_is_read_and_changed_as_one_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("line-e2e");
    let path = dir.join("三个词.pdf");
    std::fs::write(&path, three_words_pdf()).unwrap();
    let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
    let ids: Vec<u64> = engine
        .objects(doc_id)
        .await
        .iter()
        .filter(|o| o["kind"] == "text")
        .map(|o| o["id"].as_u64().unwrap())
        .collect();
    let [hello, world, foo] = ids[..] else {
        panic!("三个文字对象：{ids:?}")
    };

    // 读一行：点哪一个都是同一行；区间按字符数，补出来的空格不属于任何一段
    for clicked in [hello, world, foo] {
        let line = engine
            .call(method::TEXT_LINE, json!({ "docId": doc_id, "id": clicked }))
            .await;
        assert_eq!(line["ids"], json!([hello, world, foo]), "{line}");
        assert_eq!(line["text"], "Hello World Foo");
        assert_eq!(
            line["segments"],
            json!([
                { "id": hello, "start": 0, "end": 5, "font": "Courier" },
                { "id": world, "start": 6, "end": 11, "font": "Courier" },
                { "id": foo, "start": 12, "end": 15, "font": "Courier" },
            ])
        );
        assert!(line.get("blocked").is_none(), "{line}");
        let bounds: Vec<f64> = line["bounds"]
            .as_array()
            .expect("整行的包围盒")
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(bounds.len(), 4, "{line}");
        // 包围盒是字的墨迹（H 的左边在 20.5 之后）：盖得住第一个词的起点和最后一个词的末尾
        assert!(bounds[0] <= 21.0 && bounds[2] >= 109.0, "{bounds:?}");
    }

    // 整行改：头上没动的对象不动，后面的平移，返回这一行里全部对象
    let result = engine
        .call(
            method::EDIT_SET_TEXT,
            json!({
                "docId": doc_id, "baseVersion": 0, "id": world,
                "text": "Hello Wonderful Foo", "scope": "line",
            }),
        )
        .await;
    assert_eq!(result["ids"], json!([hello, world, foo]), "{result}");
    assert_eq!(result["tier"], 1);
    assert_eq!(result["fontReplaced"], false);
    assert_eq!(result["font"], "Courier");
    assert!(result.get("substituted").is_none() && result.get("substituteFont").is_none());
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert!(
        changed["changes"][0]["modified"]
            .as_array()
            .is_some_and(|ids| ids.contains(&json!(world)) && ids.contains(&json!(foo))),
        "{changed}"
    );
    let line = engine
        .call(method::TEXT_LINE, json!({ "docId": doc_id, "id": hello }))
        .await;
    assert_eq!(line["text"], "Hello Wonderful Foo", "{line}");

    // 参数不对：范围写错、文字里有换行、对象不存在
    let bad_scope = engine
        .call_err(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 1, "id": hello, "text": "x", "scope": "paragraph" }),
        )
        .await;
    assert_eq!(
        bad_scope["code"],
        ErrorCode::InvalidArgument.code(),
        "{bad_scope}"
    );
    let newline = engine
        .call_err(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 1, "id": hello, "text": "a\nb", "scope": "line" }),
        )
        .await;
    assert_eq!(
        newline["code"],
        ErrorCode::TextNotEditable.code(),
        "{newline}"
    );
    let missing = engine
        .call_err(method::TEXT_LINE, json!({ "docId": doc_id, "id": 9999 }))
        .await;
    assert_eq!(
        missing["code"],
        ErrorCode::ObjectNotFound.code(),
        "{missing}"
    );

    // 撤销：一步回到改之前
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let line = engine
        .call(method::TEXT_LINE, json!({ "docId": doc_id, "id": hello }))
        .await;
    assert_eq!(line["text"], "Hello World Foo", "{line}");
    // 引擎还开着这份文件时 Windows 删不掉目录：先让引擎退出
    drop(engine);
}

/// 版本比软件新的组件（`comp.tooNew`、5002）、改字前问一声（`text.checkText`）、图层面板拖进拖出编组
/// （`edit.regroup`）：参数、返回值、错误码经管道走一遍。
#[tokio::test]
async fn too_new_components_text_check_and_regroup_travel_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("left-e2e");
    let path = dir.join("三个词和一个新版本的日期.pdf");
    let stream = "BT /F1 10 Tf 1 0 0 1 20 50 Tm (Hello) Tj ET \
                  BT /F1 10 Tf 1 0 0 1 56 50 Tm (World) Tj ET \
                  BT /F1 10 Tf 1 0 0 1 92 50 Tm (Foo) Tj ET \
                  /MagComponent << /type (date) /content (2026-12-25) /size (10) /ver (2) >> BDC \
                  BT /F1 10 Tf 1 0 0 1 150 50 Tm (2026-12-25) Tj ET EMC";
    let content = format!(
        "<< /Length {} >>\nstream\n{stream}\nendstream",
        stream.len()
    );
    let pdf = classic_pdf(
        &[
            b"<< /Type /Catalog /Pages 2 0 R >>",
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 100] \
              /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
            content.as_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>",
        ],
        "",
    );
    std::fs::write(&path, pdf).unwrap();
    let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
    let ids = |objects: &[Value]| -> Vec<u64> {
        objects.iter().map(|o| o["id"].as_u64().unwrap()).collect()
    };
    let objects = engine.objects(doc_id).await;
    let [hello, world, foo, date] = ids(&objects)[..] else {
        panic!("四个对象：{objects:?}")
    };

    // 太新的组件：列得出来，参数、颜色改不了
    assert_eq!(objects[3]["comp"]["tooNew"], true, "{objects:?}");
    assert!(objects[3]["comp"].get("modified").is_none());
    for (method, params) in [
        (
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 0, "compId": date, "params": { "content": "2027-01-01" } }),
        ),
        (
            method::EDIT_SET_STYLE,
            json!({
                "docId": doc_id, "baseVersion": 0, "ids": [date],
                "fill": { "space": "rgb", "components": [1.0, 0.0, 0.0] },
            }),
        ),
    ] {
        let refused = engine.call_err(method, params).await;
        assert_eq!(refused["code"], ErrorCode::CompTooNew.code(), "{refused}");
    }

    // 改字前问一声：和随后真改返回的一样，改不了的原因和改字报的一样，问过版本号不动
    let text = json!({ "docId": doc_id, "id": world, "text": "Hello Héllo Foo", "scope": "line" });
    let check = engine.call(method::TEXT_CHECK_TEXT, text.clone()).await;
    assert!(check.get("blocked").is_none(), "{check}");
    assert!(
        check["substituted"]
            .as_str()
            .is_some_and(|s| s.contains('é')),
        "{check}"
    );
    assert!(check["substituteFont"].is_string(), "{check}");
    let newline = json!({ "docId": doc_id, "id": world, "text": "a\nb" });
    let blocked = engine.call(method::TEXT_CHECK_TEXT, newline).await;
    let refused = engine
        .call_err(
            method::EDIT_SET_TEXT,
            json!({ "docId": doc_id, "baseVersion": 0, "id": world, "text": "a\nb" }),
        )
        .await;
    assert_eq!(blocked, json!({ "blocked": refused["message"] }));
    for (id, code) in [
        (9999, ErrorCode::ObjectNotFound),
        (date, ErrorCode::InvalidArgument),
    ] {
        let refused = engine
            .call_err(
                method::TEXT_CHECK_TEXT,
                json!({ "docId": doc_id, "id": id, "text": "x" }),
            )
            .await;
        assert_eq!(refused["code"], code.code(), "{refused}");
    }
    let mut edit = text;
    edit["baseVersion"] = json!(0);
    let (_, _) = engine.edit(method::EDIT_SET_TEXT, edit).await;
    let history = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(history["entries"].as_array().map(Vec::len), Some(1));
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;

    // 拖进编组、再拖出来
    let grouped = engine
        .call(
            method::EDIT_GROUP,
            json!({ "docId": doc_id, "baseVersion": 2, "ids": [hello, world] }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;
    let group = grouped["group"].as_str().expect("组的标识").to_owned();
    engine
        .edit(
            method::EDIT_REGROUP,
            json!({
                "docId": doc_id, "baseVersion": 3, "ids": [date], "from": null, "into": group,
                "index": 0,
            }),
        )
        .await;
    let objects = engine.objects(doc_id).await;
    assert_eq!(ids(&objects), [date, hello, world, foo]);
    assert_eq!(objects[0]["groups"][0]["id"], group.as_str(), "{objects:?}");
    assert_eq!(objects[0]["comp"]["tooNew"], true);
    engine
        .edit(
            method::EDIT_REGROUP,
            json!({
                "docId": doc_id, "baseVersion": 4, "ids": [date], "from": group, "into": null,
                "index": 3,
            }),
        )
        .await;
    let objects = engine.objects(doc_id).await;
    assert_eq!(ids(&objects), [hello, world, foo, date]);
    assert!(objects[3].get("groups").is_none(), "{objects:?}");
    let history = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    let labels: Vec<&str> = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["label"].as_str().unwrap())
        .collect();
    assert!(labels.ends_with(&["移进编组", "移出编组"]), "{labels:?}");
    let refused = engine
        .call_err(
            method::EDIT_REGROUP,
            json!({
                "docId": doc_id, "baseVersion": 5, "ids": [foo], "from": group, "into": null,
                "index": 0,
            }),
        )
        .await;
    assert_eq!(refused["message"], "这些对象不在这一组里", "{refused}");
    // 引擎还开着这份文件时 Windows 删不掉目录：先让引擎退出
    drop(engine);
}

/// 颜色（《接口协议》6.4 `obj.get` 的 `style`、6.5 `edit.setStyle`）：读出填充色和描边色，改了填充色读到新的。
#[tokio::test]
async fn styles_are_read_and_changed_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let ids: Vec<u64> = engine
        .objects(doc_id)
        .await
        .iter()
        .map(|o| o["id"].as_u64().unwrap())
        .collect();
    let details = engine
        .call(
            method::OBJ_GET,
            json!({ "docId": doc_id, "ids": ids, "detail": "style" }),
        )
        .await;
    let styles: Vec<&Value> = details
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["style"])
        .collect();
    // 样本里有只填充的方块、只描边的方框、又填充又描边的方块，还有文字
    let has = |fill: bool, stroke: bool| {
        styles
            .iter()
            .any(|s| s.get("fill").is_some() == fill && s.get("stroke").is_some() == stroke)
    };
    assert!(
        has(true, false) && has(false, true) && has(true, true),
        "{details}"
    );
    assert!(details[0].get("text").is_none(), "只给请求的那一类详情");

    let filled = details
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["style"].get("fill").is_some() && d["style"].get("stroke").is_none())
        .map(|d| d["id"].as_u64().unwrap())
        .unwrap();
    engine
        .edit(
            method::EDIT_SET_STYLE,
            json!({
                "docId": doc_id, "baseVersion": 0, "ids": [filled],
                "fill": { "space": "rgb", "components": [0, 0, 1] },
            }),
        )
        .await;
    let after = engine
        .call(
            method::OBJ_GET,
            json!({ "docId": doc_id, "ids": [filled], "detail": "style" }),
        )
        .await;
    assert_eq!(
        after[0]["style"],
        json!({
            "fill": { "space": "rgb", "components": [0.0, 0.0, 1.0] }, "opacity": 1.0,
            "blendMode": "normal",
        })
    );
}

/// 形状工具和路径外观（《接口协议》6.5 `edit.insertShape`、`edit.setStyle`，6.4 `obj.get` 的 `style`）：
/// 画一个圆角矩形，读出样子，一样一样地改，不合法的拒绝，撤销到画之前。
#[tokio::test]
async fn shapes_are_drawn_and_restyled_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let total = engine.objects(doc_id).await.len();
    let rgb = |r: f32, g: f32, b: f32| json!({ "space": "rgb", "components": [r, g, b] });
    let insert = |version: u64, style: Value| {
        json!({
            "docId": doc_id, "baseVersion": version, "pageId": 0, "shape": "roundRect",
            "from": [140, 120], "to": [40, 60], "radius": 8, "style": style,
        })
    };

    // 填充、描边都没有的画不了
    let bare = json!({ "lineWidth": 1, "dash": "solid", "opacity": 1 });
    let nothing = engine
        .call_err(method::EDIT_INSERT_SHAPE, insert(0, bare))
        .await;
    assert_eq!(
        nothing["code"],
        ErrorCode::InvalidArgument.code(),
        "{nothing}"
    );
    let style = json!({
        "fill": rgb(1.0, 0.0, 0.0), "stroke": rgb(0.0, 0.0, 0.0),
        "lineWidth": 2, "dash": "dashed", "opacity": 0.5,
    });
    let drawn = engine
        .call(method::EDIT_INSERT_SHAPE, insert(0, style))
        .await;
    assert_eq!(drawn["version"], 1, "{drawn}");
    let id = drawn["compId"].as_u64().expect("compId");
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["changes"][0]["added"], json!([id]));
    let object = engine
        .objects(doc_id)
        .await
        .into_iter()
        .find(|o| o["id"] == id)
        .expect("画的图形在列表里");
    assert_eq!(
        (&object["kind"], &object["added"]),
        (&json!("path"), &json!(true))
    );
    assert!(object.get("comp").is_none(), "画出来的不是组件：{object}");

    let read = json!({ "docId": doc_id, "ids": [id], "detail": "style" });
    let got = engine.call(method::OBJ_GET, read.clone()).await;
    assert_eq!(
        got[0]["style"],
        json!({
            "fill": rgb(1.0, 0.0, 0.0), "stroke": rgb(0.0, 0.0, 0.0),
            "lineWidth": 2.0, "dash": "dashed", "opacity": 0.5, "blendMode": "normal",
        })
    );

    let set = |version: u64, change: Value| {
        let mut params = json!({ "docId": doc_id, "baseVersion": version, "ids": [id] });
        params
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        params
    };
    for (version, change) in [
        (1, json!({ "lineWidth": 6 })),
        (2, json!({ "stroke": rgb(0.0, 0.0, 1.0) })),
        (3, json!({ "noFill": true })),
        (4, json!({ "opacity": 0.25 })),
        (5, json!({ "dash": "dotted" })),
    ] {
        let (next, changed) = engine
            .edit(method::EDIT_SET_STYLE, set(version, change))
            .await;
        assert_eq!(next, version + 1);
        assert_eq!(changed["changes"][0]["modified"], json!([id]));
    }
    let got = engine.call(method::OBJ_GET, read).await;
    assert_eq!(
        got[0]["style"],
        json!({
            "stroke": rgb(0.0, 0.0, 1.0), "lineWidth": 6.0, "dash": "dotted", "opacity": 0.25,
            "blendMode": "normal",
        })
    );
    // 混合模式：改成正片叠底，再改回正常
    for (version, mode) in [(6, "multiply"), (7, "normal")] {
        let (next, changed) = engine
            .edit(
                method::EDIT_SET_STYLE,
                set(version, json!({ "blendMode": mode })),
            )
            .await;
        assert_eq!(next, version + 1);
        assert_eq!(changed["changes"][0]["modified"], json!([id]));
        let read = json!({ "docId": doc_id, "ids": [id], "detail": "style" });
        let got = engine.call(method::OBJ_GET, read).await;
        assert_eq!(got[0]["style"]["blendMode"], mode, "{got}");
    }
    // 没有填充了，描边去不掉；noFill、noStroke 不能是 false；线型不能写 custom；一次只能改一样
    for change in [
        json!({ "noStroke": true }),
        json!({ "noFill": false }),
        json!({ "dash": "custom" }),
        json!({ "lineWidth": 0.05 }),
        json!({ "noFill": true, "lineWidth": 2 }),
        json!({}),
    ] {
        let refused = engine
            .call_err(method::EDIT_SET_STYLE, set(8, change))
            .await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{refused}"
        );
    }

    for _ in 0..8 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    assert_eq!(engine.objects(doc_id).await.len(), total);
}

/// 调整层级（《接口协议》6.5 `edit.zOrder`）：置于顶层、原地不动不推送、跨内容流拒绝、参数不全、撤销。
#[tokio::test]
async fn objects_are_reordered_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let ids = |objects: &[Value]| -> Vec<u64> {
        objects.iter().map(|o| o["id"].as_u64().unwrap()).collect()
    };
    let before = ids(&engine.objects(doc_id).await);
    let first = before[1];

    let (version, changed) = engine
        .edit(
            method::EDIT_Z_ORDER,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [first], "op": "front" }),
        )
        .await;
    assert_eq!(version, 1);
    assert_eq!(changed["changes"][0]["modified"], json!([first]));
    let after = ids(&engine.objects(doc_id).await);
    assert_eq!(after.last(), Some(&first));
    assert_eq!(after.len(), before.len());

    // 已经在最上面：版本号不变，不推送 doc.changed
    let still = engine
        .call(
            method::EDIT_Z_ORDER,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": [first], "op": "front" }),
        )
        .await;
    assert_eq!(still, json!({ "version": 1 }));
    assert!(
        !engine
            .events
            .iter()
            .any(|(_, name, _)| name == event::DOC_CHANGED)
    );

    // 新放的组件在 PDFium 追加的另一段内容流里：一样能挪到原有对象下面
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 1, "pageId": 0,
                "type": "code128", "params": {}, "at": [20, 200],
            }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;
    let (version, _) = engine
        .edit(
            method::EDIT_Z_ORDER,
            json!({ "docId": doc_id, "baseVersion": 2, "ids": [placed["compId"]], "op": "back" }),
        )
        .await;
    assert_eq!(version, 3);
    let across = ids(&engine.objects(doc_id).await);
    assert_eq!(across.first().copied(), placed["compId"].as_u64());
    assert_eq!(across[1..], after);
    let missing = engine
        .call_err(
            method::EDIT_Z_ORDER,
            json!({ "docId": doc_id, "baseVersion": 3, "ids": [first], "op": "index" }),
        )
        .await;
    assert_eq!(missing["code"], ErrorCode::InvalidArgument.code());

    // 撤销置于底层、置入和置于顶层：回到原来的顺序
    for _ in 0..3 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    assert_eq!(ids(&engine.objects(doc_id).await), before);
}

/// 改设置（`session.configure`）：撤销步数上限马上作用到开着的文档，以后打开的也按它；超出范围的拒绝。
#[tokio::test]
async fn the_history_limit_is_configured_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let target = engine
        .objects(doc_id)
        .await
        .iter()
        .find(|o| o["kind"] == "path" && o["pickable"] == true)
        .and_then(|o| o["id"].as_u64())
        .expect("样本里有方块");
    for version in 0..3 {
        engine
            .edit(
                method::EDIT_TRANSFORM,
                json!({ "docId": doc_id, "baseVersion": version, "ids": [target], "matrix": [1, 0, 0, 1, 5, 0] }),
            )
            .await;
    }
    let steps = |list: Value| list["entries"].as_array().unwrap().len();
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(steps(list), 3);

    let ok = engine
        .call(
            method::SESSION_CONFIGURE,
            json!({ "historyLimit": 2, "recoveryIntervalSec": 60 }),
        )
        .await;
    assert_eq!(ok, true);
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(steps(list), 2, "最早的一步丢掉了");

    let other = engine.open("color-devicergb.pdf").await;
    let square = engine
        .objects(other)
        .await
        .iter()
        .find(|o| o["kind"] == "path" && o["pickable"] == true)
        .and_then(|o| o["id"].as_u64())
        .expect("样本里有方块");
    for version in 0..3 {
        engine
            .edit(
                method::EDIT_TRANSFORM,
                json!({ "docId": other, "baseVersion": version, "ids": [square], "matrix": [1, 0, 0, 1, 5, 0] }),
            )
            .await;
    }
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": other }))
        .await;
    assert_eq!(steps(list), 2, "以后打开的也按新上限");

    for params in [
        json!({ "historyLimit": 0 }),
        json!({ "recoveryIntervalSec": 5 }),
    ] {
        let refused = engine.call_err(method::SESSION_CONFIGURE, params).await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{refused}"
        );
    }
}

/// 历史记录（《接口协议》6.8 `history.list`、`history.jump`）：列出每一步，一次跳几步，越界报错。
#[tokio::test]
async fn history_is_listed_and_jumped_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let before = engine.objects(doc_id).await;
    let target = before
        .iter()
        .find(|o| o["kind"] == "path" && o["pickable"] == true)
        .and_then(|o| o["id"].as_u64())
        .expect("样本里有方块");

    let empty = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(empty, json!({ "entries": [], "current": 0 }));

    engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [target], "matrix": [1, 0, 0, 1, 5, 0] }),
        )
        .await;
    engine
        .edit(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": [target] }),
        )
        .await;
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(list["current"], 2);
    let entries = list["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| (e["index"].as_u64().unwrap(), e["label"].as_str().unwrap()))
            .collect::<Vec<_>>(),
        [(1, "移动 1 个对象"), (2, "删除 1 个对象")]
    );
    assert!(entries.iter().all(|e| e["time"].as_u64().unwrap() > 0));

    // 跳回打开时的样子：两步合成一条 doc.changed，删掉的对象回来了
    let (version, changed) = engine
        .edit(method::HISTORY_JUMP, json!({ "docId": doc_id, "index": 0 }))
        .await;
    assert_eq!(version, 4);
    assert_eq!(changed["changes"].as_array().unwrap().len(), 1, "{changed}");
    assert_eq!(changed["changes"][0]["added"], json!([target]));
    assert_eq!(engine.objects(doc_id).await, before);
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    assert_eq!(
        (&list["current"], list["entries"].as_array().unwrap().len()),
        (&json!(0), 2)
    );

    let (version, _) = engine
        .edit(method::HISTORY_JUMP, json!({ "docId": doc_id, "index": 2 }))
        .await;
    assert_eq!(version, 6);
    // 原地不动：版本号不变，不推送 doc.changed
    let still = engine
        .call(method::HISTORY_JUMP, json!({ "docId": doc_id, "index": 2 }))
        .await;
    assert_eq!(still, json!({ "version": 6 }));
    // 事件先于应答发出：应答到了还没有，就是没发
    assert!(
        !engine
            .events
            .iter()
            .any(|(_, name, _)| name == event::DOC_CHANGED)
    );
    let beyond = engine
        .call_err(method::HISTORY_JUMP, json!({ "docId": doc_id, "index": 3 }))
        .await;
    assert_eq!(
        beyond["code"],
        ErrorCode::InvalidArgument.code(),
        "{beyond}"
    );
}

#[tokio::test]
async fn template_export_and_new_draft_use_independent_files() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("template");
    let original = dir.join("原稿.pdf");
    let template = dir.join("模板.pdf");
    let draft = dir.join("未命名-1.pdf");
    let saved = dir.join("副本.pdf");
    let blank = dir.join("空白.pdf");
    std::fs::copy(sample("color-devicergb.pdf"), &original).unwrap();
    let original_bytes = std::fs::read(&original).unwrap();
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": original }))
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "text", "params": { "content": "Template source" }, "at": [20, 80],
            }),
        )
        .await;
    let preview = engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": doc_id, "path": template }),
        )
        .await;
    assert_eq!(preview["pageCount"], 1);
    assert!(
        preview["thumbnail"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo")
    );
    assert_eq!(std::fs::read(&original).unwrap(), original_bytes);
    let template_bytes = std::fs::read(&template).unwrap();

    std::fs::copy(&template, &draft).unwrap();
    let copied = engine
        .call(method::DOC_OPEN, json!({ "path": draft, "draft": true }))
        .await;
    let draft_id = copied["docId"].as_u64().unwrap();
    assert_eq!(copied["draft"], true);
    assert_eq!(copied["unsaved"], true);
    let records = engine.recovery_state();
    assert!(
        records["docs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| { record["path"] == json!(draft) && record["draft"] == true })
    );
    let objects = engine.objects(draft_id).await;
    let component = objects.last().unwrap();
    assert_eq!(component["comp"]["params"]["content"], "Template source");
    let refusal = engine
        .call_err(method::DOC_SAVE, json!({ "docId": draft_id }))
        .await;
    assert_eq!(refusal["code"], ErrorCode::InvalidArgument.code());

    engine
        .edit(
            method::COMP_UPDATE,
            json!({
                "docId": draft_id, "baseVersion": 0, "compId": component["id"],
                "params": { "content": "Edited copy" },
            }),
        )
        .await;
    engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": draft_id, "path": saved }),
        )
        .await;
    let (_, event) = engine.event(event::DOC_SAVED).await;
    assert_eq!(event["path"], json!(saved));
    assert_eq!(std::fs::read(&template).unwrap(), template_bytes);
    let again = engine
        .call(method::DOC_OPEN, json!({ "path": saved }))
        .await;
    let edited = engine.objects(again["docId"].as_u64().unwrap()).await;
    assert_eq!(
        edited.last().unwrap()["comp"]["params"]["content"],
        "Edited copy"
    );
    let records = engine.recovery_state();
    assert!(
        !records["docs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["path"] == json!(draft))
    );

    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": blank, "width": 595.2756, "height": 841.8898 }),
        )
        .await;
    let blank_doc = engine
        .call(method::DOC_OPEN, json!({ "path": blank, "draft": true }))
        .await;
    assert_eq!(blank_doc["pageCount"], 1);
    assert!(
        engine
            .objects(blank_doc["docId"].as_u64().unwrap())
            .await
            .is_empty()
    );
    assert!((blank_doc["pageWidth"].as_f64().unwrap() - 595.2756).abs() < 0.01);

    drop(engine);
    for file in [original, template, draft, saved, blank] {
        std::fs::remove_file(file).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

/// 每一页（`doc.snapshot`）的显示宽高，按页序。
async fn page_sizes(engine: &mut Engine, doc_id: u64) -> Vec<(f64, f64)> {
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    snapshot["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|page| {
            (
                page["width"].as_f64().unwrap(),
                page["height"].as_f64().unwrap(),
            )
        })
        .collect()
}

/// `doc.createBlank` 的 `pages`：建出这么多页一样大的空白页；不给就是一页（老的调用）；页数、尺寸超出范围报 3005，
/// 什么也不写。
#[tokio::test]
async fn blank_documents_have_the_requested_number_of_equal_pages() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("blank-e2e");
    let (width, height) = (283.4646, 425.1969); // 100×150 mm

    // 三页：每页一样大，上面什么也没有
    let three = dir.join("三页.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": three, "width": width, "height": height, "pages": 3 }),
        )
        .await;
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": three }))
        .await;
    assert_eq!(opened["pageCount"], 3);
    let doc_id = opened["docId"].as_u64().unwrap();
    let sizes = page_sizes(&mut engine, doc_id).await;
    assert_eq!(sizes.len(), 3);
    for (page, (w, h)) in sizes.iter().enumerate() {
        assert!((w - width).abs() < 0.01, "第 {} 页宽 {w}", page + 1);
        assert!((h - height).abs() < 0.01, "第 {} 页高 {h}", page + 1);
        let objects = engine
            .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": page }))
            .await;
        assert_eq!(
            objects.as_array().map(Vec::len),
            Some(0),
            "第 {} 页",
            page + 1
        );
    }

    // 不给 pages：一页，和以前一样
    let one = dir.join("一页.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": one, "width": width, "height": height }),
        )
        .await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": one })).await;
    assert_eq!(opened["pageCount"], 1);

    // 最多 500 页
    let most = dir.join("五百页.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": most, "width": 200.0, "height": 300.0, "pages": 500 }),
        )
        .await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": most })).await;
    assert_eq!(opened["pageCount"], 500);
    let sizes = page_sizes(&mut engine, opened["docId"].as_u64().unwrap()).await;
    assert!(sizes.iter().all(|size| *size == (200.0, 300.0)));

    // 范围外：页数 0、501，边长太小、太大；都报 3005，说法是写给用户看的，文件没有写
    for (what, mut params) in [
        (
            "0 页",
            json!({ "width": width, "height": height, "pages": 0 }),
        ),
        (
            "501 页",
            json!({ "width": width, "height": height, "pages": 501 }),
        ),
        (
            "宽 0.5 pt",
            json!({ "width": 0.5, "height": height, "pages": 2 }),
        ),
        (
            "高 14401 pt",
            json!({ "width": width, "height": 14401.0, "pages": 2 }),
        ),
    ] {
        let path = dir.join("不行.pdf");
        params["path"] = json!(path);
        let refused = engine.call_err(method::DOC_CREATE_BLANK, params).await;
        assert_eq!(refused["code"], ErrorCode::InvalidArgument.code(), "{what}");
        let message = refused["message"].as_str().unwrap();
        assert!(
            message.contains("页数") || message.contains("尺寸"),
            "{what}：{message}"
        );
        assert!(!path.exists(), "{what}：不该写出文件");
    }

    drop(engine);
}

/// 保存（《接口协议》6.1 `doc.save`）：存回原文件、另存为、增量保存、事件、恢复文件跟着换路径、出错。
#[tokio::test]
async fn documents_are_saved_in_place_and_saved_as_a_new_file() {
    let dir = TempDir::new("save-e2e");
    let original = dir.join("提单.pdf");
    std::fs::copy(sample("freight-bl-composite.pdf"), &original).unwrap();
    let before = std::fs::read(&original).unwrap();
    let path = original.to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = doc["docId"].as_u64().unwrap();
    let objects = engine.objects(doc_id).await.len();
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "BL-0001" }, "at": [100, 700],
            }),
        )
        .await;
    let comp_id = placed["compId"].as_u64().unwrap();
    engine.event(event::DOC_CHANGED).await;

    // 存回原文件
    let saved = engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    assert_eq!(saved["path"], path);
    assert_eq!(saved["title"], "提单.pdf");
    let (_, event) = engine.event(event::DOC_SAVED).await;
    assert_eq!(
        event,
        json!({ "docId": doc_id, "path": path, "title": "提单.pdf", "mode": "full", "version": 1 })
    );
    let on_disk = std::fs::read(&original).unwrap();
    assert_ne!(on_disk, before);
    assert_eq!(saved["bytes"], on_disk.len());
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "不留临时文件：{names:?}");

    // 存出来的文件再打开一份：组件在，参数在
    let reopened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let again = engine.objects(reopened["docId"].as_u64().unwrap()).await;
    assert_eq!(again.len(), objects + 1);
    assert_eq!(
        again.last().unwrap()["comp"]["params"]["content"],
        "BL-0001"
    );

    // 改参数之后另存为：新文件里是新内容，原文件不动；文档的路径换成新的，恢复文件也跟着换
    engine
        .edit(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 1, "compId": comp_id, "params": { "content": "BL-0002" } }),
        )
        .await;
    let copy = dir.join("提单-改.pdf").to_string_lossy().into_owned();
    let saved = engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "mode": "full", "path": copy }),
        )
        .await;
    assert_eq!(
        (&saved["path"], &saved["title"]),
        (&json!(copy), &json!("提单-改.pdf"))
    );
    let (_, event) = engine.event(event::DOC_SAVED).await;
    assert_eq!(
        (&event["path"], &event["version"]),
        (&json!(copy), &json!(2))
    );
    assert_eq!(
        std::fs::read(&original).unwrap(),
        on_disk,
        "另存为不动原文件"
    );
    let copied = engine.call(method::DOC_OPEN, json!({ "path": copy })).await;
    let in_copy = engine.objects(copied["docId"].as_u64().unwrap()).await;
    assert_eq!(
        in_copy.last().unwrap()["comp"]["params"]["content"],
        "BL-0002"
    );
    let recovered: Vec<_> = engine.recovery_state()["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["path"].as_str().unwrap().to_owned())
        .collect();
    assert!(recovered.contains(&copy), "{recovered:?}");

    // 增量保存：另存为的那份字节一个不动，改过的追加在后面；没改再存一次，文件不变
    let before_increment = std::fs::read(&copy).unwrap();
    engine
        .edit(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 2, "compId": comp_id, "params": { "content": "BL-0003" } }),
        )
        .await;
    let saved = engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "mode": "incremental" }),
        )
        .await;
    assert_eq!(saved["mode"], "incremental");
    let (_, event) = engine.event(event::DOC_SAVED).await;
    assert_eq!(
        (&event["mode"], &event["version"]),
        (&json!("incremental"), &json!(3))
    );
    let incremented = std::fs::read(&copy).unwrap();
    assert!(incremented.len() > before_increment.len());
    assert!(incremented.starts_with(&before_increment), "原来的字节不动");
    let reread = engine.call(method::DOC_OPEN, json!({ "path": copy })).await;
    let in_increment = engine.objects(reread["docId"].as_u64().unwrap()).await;
    assert_eq!(
        in_increment.last().unwrap()["comp"]["params"]["content"],
        "BL-0003"
    );
    engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "mode": "incremental" }),
        )
        .await;
    engine.event(event::DOC_SAVED).await;
    assert_eq!(std::fs::read(&copy).unwrap(), incremented, "没改不追加");

    // 存不进去的地方报 E_WRITE_FAILED，原因可以直接显示
    let nowhere = dir
        .join("没有这个目录")
        .join("a.pdf")
        .to_string_lossy()
        .into_owned();
    let failed = engine
        .call_err(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "path": nowhere }),
        )
        .await;
    assert_eq!(failed["code"], ErrorCode::WriteFailed.code(), "{failed}");
    assert_eq!(failed["message"], "保存的位置不存在");

    drop(engine);
}

/// 一页、带一个签名域的 PDF（签名本身是假的，PDFium 只看有没有签名域）。
fn signed_pdf() -> Vec<u8> {
    let objects: [&[u8]; 5] = [
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] /SigFlags 3 >> >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Annots [4 0 R] >>",
        b"<< /FT /Sig /T (Signature1) /Type /Annot /Subtype /Widget /Rect [0 0 0 0] /P 3 0 R /V 5 0 R >>",
        b"<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /adbe.pkcs7.detached /ByteRange [0 0 0 0] /Contents <00> >>",
    ];
    classic_pdf(&objects, "")
}

/// 一页、加了密的 PDF：标准安全处理器（40 位 RC4），两个口令都是空的，打开不用输口令。O、U 按空口令和这个 /ID
/// 算好；没有字符串和流，不用另外加密。
fn encrypted_pdf() -> Vec<u8> {
    let objects: [&[u8]; 4] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>",
        b"<< /Filter /Standard /V 1 /R 2 /P -4 /O <2055C756C72E1AD702608E8196ACAD447AD32D17CFF583235F6DD15FED7DAB67> \
          /U <B6271BB74F4FD4BF931172DCDE8682912EDC27B84AD0DC7CB83DC19FB91734D5> >>",
    ];
    classic_pdf(
        &objects,
        "/Encrypt 4 0 R /ID [<000102030405060708090A0B0C0D0E0F> <000102030405060708090A0B0C0D0E0F>]",
    )
}

/// 按对象（从 1 号起，1 号是目录）拼一份经典交叉引用表的 PDF。
fn classic_pdf(objects: &[&[u8]], trailer_extra: &str) -> Vec<u8> {
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    let size = objects.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {size} /Root 1 0 R {trailer_extra} >>\nstartxref\n{xref}\n%%EOF\n"
        )
        .as_bytes(),
    );
    pdf
}

/// `doc.open` 带着签名、加密的标记（界面据此灰掉优化保存），普通文档没有；这两种写不了副本。
#[tokio::test]
async fn signed_and_encrypted_documents_say_so_and_cannot_be_copied() {
    let dir = TempDir::new("flags-e2e");
    let signed = dir.join("合同.pdf");
    std::fs::write(&signed, signed_pdf()).unwrap();
    let encrypted = dir.join("加密.pdf");
    std::fs::write(&encrypted, encrypted_pdf()).unwrap();
    let copy = dir.join("副本.pdf");

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let plain = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("freight-bl-composite.pdf") }),
        )
        .await;
    assert_eq!(
        (plain.get("signed"), plain.get("encrypted")),
        (None, None),
        "{plain}"
    );
    for (file, flags, code, message) in [
        (
            &signed,
            (Some(&json!(true)), None),
            ErrorCode::SignedFullSave,
            None,
        ),
        (
            &encrypted,
            (None, Some(&json!(true))),
            ErrorCode::Unsupported,
            Some("加密的文档不能优化保存"),
        ),
    ] {
        let doc = engine.call(method::DOC_OPEN, json!({ "path": file })).await;
        assert_eq!((doc.get("signed"), doc.get("encrypted")), flags, "{doc}");
        let error = engine
            .call_err(
                method::DOC_WRITE_COPY,
                json!({ "docId": doc["docId"], "path": copy }),
            )
            .await;
        assert_eq!(error["code"], code.code(), "{error}");
        if let Some(message) = message {
            assert_eq!(error["message"], message);
        }
        assert!(!copy.exists());
    }

    drop(engine);
}

/// 写副本（优化保存的快照）带着没存的修改，文档本身不变：版本号照旧，原文件不动，之后照样能存。
#[tokio::test]
async fn a_copy_carries_unsaved_changes_and_leaves_the_document_alone() {
    let dir = TempDir::new("copy-e2e");
    let file = dir.join("提单.pdf");
    std::fs::copy(sample("freight-bl-composite.pdf"), &file).unwrap();
    let original = std::fs::read(&file).unwrap();
    let copy = dir.join("副本.pdf");

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc = engine.call(method::DOC_OPEN, json!({ "path": file })).await;
    let doc_id = doc["docId"].as_u64().unwrap();
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "UNSAVED" }, "at": [20, 60],
            }),
        )
        .await;

    let refused = engine
        .call_err(
            method::DOC_WRITE_COPY,
            json!({ "docId": doc_id, "path": file }),
        )
        .await;
    assert_eq!(refused["code"], ErrorCode::InvalidArgument.code());
    let written = engine
        .call(
            method::DOC_WRITE_COPY,
            json!({ "docId": doc_id, "path": copy }),
        )
        .await;
    assert_eq!(written["bytes"], std::fs::metadata(&copy).unwrap().len());
    assert_eq!(std::fs::read(&file).unwrap(), original, "原文件不动");
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 1);

    let copied = engine.call(method::DOC_OPEN, json!({ "path": copy })).await;
    let objects = engine.objects(copied["docId"].as_u64().unwrap()).await;
    assert_eq!(
        objects.last().unwrap()["comp"]["params"]["content"],
        "UNSAVED"
    );
    let saved = engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    assert_eq!(saved["mode"], "full");

    drop(engine);
}

/// 已签名的文档（方案 9.2）：不指定方式时增量保存，签名签的那一版不动；指定完整重写报 E_SIGNED_FULL_SAVE。
#[tokio::test]
async fn signed_documents_are_saved_incrementally() {
    let dir = TempDir::new("signed-e2e");
    let file = dir.join("合同.pdf");
    let signed = signed_pdf();
    std::fs::write(&file, &signed).unwrap();
    let path = file.to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = doc["docId"].as_u64().unwrap();
    engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "AFTER-SIGN" }, "at": [20, 60],
            }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;

    let full = engine
        .call_err(method::DOC_SAVE, json!({ "docId": doc_id, "mode": "full" }))
        .await;
    assert_eq!(full["code"], ErrorCode::SignedFullSave.code(), "{full}");
    assert_eq!(std::fs::read(&file).unwrap(), signed, "没存就不动文件");

    let saved = engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    assert_eq!(saved["mode"], "incremental");
    let (_, event) = engine.event(event::DOC_SAVED).await;
    assert_eq!(event["mode"], "incremental");
    let on_disk = std::fs::read(&file).unwrap();
    assert!(on_disk.starts_with(&signed), "签名签的那一版不动");
    let reopened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let objects = engine.objects(reopened["docId"].as_u64().unwrap()).await;
    assert_eq!(
        objects.last().unwrap()["comp"]["params"]["content"],
        "AFTER-SIGN"
    );

    drop(engine);
}

impl Engine {
    /// 已经读到、还没被取走的 `fidelity.result` 有几条。
    fn buffered_fidelity_results(&self) -> usize {
        self.events
            .iter()
            .filter(|(_, name, _)| name == event::FIDELITY_RESULT)
            .count()
    }

    async fn fidelity_of_first_page(&mut self, doc_id: u64) -> Value {
        let snapshot = self
            .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
            .await;
        snapshot["pages"][0]["fidelity"].clone()
    }
}

/// 保真校验（《接口协议》6.9、方案 2.3）。页面显示之后，引擎趁空闲自己校验并推送结论，用户第一次修改时
/// 不用等；也可以点名马上校验；修改命令顺带校验的页同样推送。快照里带着现在知道的状态。
#[tokio::test]
async fn fidelity_is_checked_ahead_of_time_and_on_request() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let ok = json!({ "docId": doc_id, "pageId": 0, "status": "ok" });

    // 刚打开，页面还没有显示过：不校验。
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["pages"][0]["fidelity"], "pending");
    assert!(snapshot["pages"][0].get("fidelityReason").is_none());

    // 渲染了一块瓦片，说明这一页显示出来了。没有人要求，引擎自己校验并推送。
    engine.render_tile(doc_id, 1.0, 0, 0).await;
    let (_, result) = engine.event(event::FIDELITY_RESULT).await;
    assert_eq!(result, ok);
    assert_eq!(engine.fidelity_of_first_page(doc_id).await, "ok");

    // 再渲染多少块也只校验这一次。
    engine.render_tile(doc_id, 2.0, 0, 0).await;
    engine.render_tile(doc_id, 2.0, 512, 0).await;
    assert_eq!(engine.fidelity_of_first_page(doc_id).await, "ok");
    assert_eq!(engine.buffered_fidelity_results(), 0);

    // 点名校验：已经有结论的页也回一条，调用方总能等到答复。
    let reply = engine
        .call(
            method::FIDELITY_CHECK,
            json!({ "docId": doc_id, "pageIds": [0] }),
        )
        .await;
    assert_eq!(reply, Value::Null);
    let (_, result) = engine.event(event::FIDELITY_RESULT).await;
    assert_eq!(result, ok);

    // 页号不对：整条请求不做，一条结论也不发。
    let bad = engine
        .call_err(
            method::FIDELITY_CHECK,
            json!({ "docId": doc_id, "pageIds": [0, 9] }),
        )
        .await;
    assert_eq!(bad["code"], ErrorCode::InvalidArgument.code(), "{bad}");
    assert_eq!(engine.fidelity_of_first_page(doc_id).await, "ok");
    assert_eq!(engine.buffered_fidelity_results(), 0);

    // 没显示过、也没点名校验的页，第一条修改命令会先校验它，结论一样推送。
    let fresh = engine.open("color-devicergb.pdf").await;
    assert_ne!(fresh, doc_id);
    let id = engine.objects(fresh).await[0]["id"].as_u64().unwrap();
    engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({ "docId": fresh, "baseVersion": 0, "ids": [id], "matrix": [1, 0, 0, 1, 3, 0] }),
        )
        .await;
    let (_, result) = engine.event(event::FIDELITY_RESULT).await;
    assert_eq!(
        result,
        json!({ "docId": fresh, "pageId": 0, "status": "ok" })
    );

    // 原版 PDFium 的生成器写不出渐变（方案 2.1）：带渐变的页只能叠加内容，结论里带着原因，快照里也有。
    // 默认链接的修补版写得出，这一页能改。两种结论都接受，但事件和快照要一致。
    let shading = engine.open("shading-axial.pdf").await;
    engine
        .call(
            method::FIDELITY_CHECK,
            json!({ "docId": shading, "pageIds": [0] }),
        )
        .await;
    let (_, result) = engine.event(event::FIDELITY_RESULT).await;
    assert_eq!(result["docId"], shading);
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": shading }))
        .await;
    let page = &snapshot["pages"][0];
    assert_eq!(page["fidelity"], result["status"]);
    match result["status"].as_str() {
        Some("overlayOnly") => {
            let reason = result["reason"].as_str().expect("要给出原因");
            assert!(!reason.is_empty());
            assert_eq!(page["fidelityReason"], reason);
        }
        Some("ok") => {
            assert!(result.get("reason").is_none());
            assert!(page.get("fidelityReason").is_none());
        }
        other => panic!("结论只能是 ok 或 overlayOnly：{other:?}"),
    }
}

/// 分层渲染（拖动预览，方案 3.2）：`render.tiles` 带上 `layer`，同一块瓦片可以只画底图（去掉选中的对象）
/// 或者只画对象层（只有选中的对象，别处透明）。渲染完文档没有变，照常能改。
#[tokio::test]
async fn layered_tiles_split_a_page_into_a_base_and_an_object_layer() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    // 300×200 pt 的一页，上排三个 RGB 色块。1 倍缩放下第一个色块的中心在像素 (50, 50)，第二个在 (130, 50)。
    let doc_id = engine.open("color-devicergb.pdf").await;
    let objects = engine.objects(doc_id).await;
    let first = objects[0]["id"].as_u64().unwrap();
    assert_eq!(objects[0]["bbox"], json!([20.0, 120.0, 80.0, 180.0]));
    let region = shm::open(&engine.session).unwrap();

    /// 一块瓦片里某个像素的 BGRA。
    fn pixel(tile: &[u8], x: usize, y: usize) -> [u8; 4] {
        let at = (y * shm::TILE_SIZE as usize + x) * 4;
        [tile[at], tile[at + 1], tile[at + 2], tile[at + 3]]
    }
    const FIRST: (usize, usize) = (50, 50);
    const SECOND: (usize, usize) = (130, 50);
    /// 页面之外：1 倍缩放下页面只占瓦片的左上角
    const OUTSIDE: (usize, usize) = (400, 400);
    const PAPER: [u8; 4] = [255, 255, 255, 255];
    const NOTHING: [u8; 4] = [0, 0, 0, 0];
    let is_ink = |px: [u8; 4]| px[3] == 255 && px[..3].iter().all(|&c| c < 240);

    let tile = async |engine: &mut Engine, layer: Option<Value>| {
        let (_, ready) = engine.render_tile_of(doc_id, 1.0, (0, 0), layer).await;
        let slot = u32::try_from(ready["slot"].as_u64().unwrap()).unwrap();
        let generation = u32::try_from(ready["generation"].as_u64().unwrap()).unwrap();
        region.read_tile(slot, generation).unwrap()
    };

    let whole = tile(&mut engine, None).await;
    assert!(is_ink(pixel(&whole, FIRST.0, FIRST.1)));
    assert!(is_ink(pixel(&whole, SECOND.0, SECOND.1)));
    assert_eq!(pixel(&whole, OUTSIDE.0, OUTSIDE.1), PAPER);
    // 整页的请求记成了视图（恢复文件，每记一次 revision 加一）
    let view = engine.recovery_state();
    assert_eq!(view["docs"][0]["pageId"], 0, "{view}");

    // 底图：第一个色块不见了，露出白纸；别的对象都在
    let base = tile(
        &mut engine,
        Some(json!({ "mode": "without", "objectIds": [first] })),
    )
    .await;
    assert_eq!(pixel(&base, FIRST.0, FIRST.1), PAPER);
    assert_eq!(
        pixel(&base, SECOND.0, SECOND.1),
        pixel(&whole, SECOND.0, SECOND.1)
    );
    assert_eq!(pixel(&base, OUTSIDE.0, OUTSIDE.1), PAPER);

    // 对象层：只有第一个色块，颜色和整页里的一样；别处（包括页面之外）全透明
    let only = tile(
        &mut engine,
        Some(json!({ "mode": "only", "objectIds": [first] })),
    )
    .await;
    assert_eq!(
        pixel(&only, FIRST.0, FIRST.1),
        pixel(&whole, FIRST.0, FIRST.1)
    );
    assert_eq!(pixel(&only, SECOND.0, SECOND.1), NOTHING);
    assert_eq!(pixel(&only, OUTSIDE.0, OUTSIDE.1), NOTHING);
    // 两层叠起来就是整页：对象层不透明的地方用它，其余用底图
    let stacked: Vec<u8> = only
        .as_chunks::<4>()
        .0
        .iter()
        .zip(base.as_chunks::<4>().0)
        .flat_map(|(top, bottom)| if top[3] == 255 { *top } else { *bottom })
        .collect();
    let differing = stacked
        .as_chunks::<4>()
        .0
        .iter()
        .zip(whole.as_chunks::<4>().0)
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(differing, 0, "底图加对象层应当和整页一模一样");

    // 对象不在这一页上：这一批瓦片渲染不出来，没有 tileReady；之后的请求不受影响
    engine
        .call(
            method::RENDER_TILES,
            json!({
                "docId": doc_id, "pageId": 0, "scale": 1.0, "tiles": [{ "x": 0, "y": 0 }],
                "priority": "visible",
                "layer": { "mode": "only", "objectIds": [first, 987_654] },
            }),
        )
        .await;

    // 各层的请求是拖动预览要的，不是用户换了地方看：恢复文件里记的视图没有动过
    assert_eq!(engine.recovery_state(), view, "分层渲染的请求不该记成视图");

    // 分层渲染不留痕迹：整页的瓦片和之前逐字节相同，文档版本没有变，照常能改
    let again = tile(&mut engine, None).await;
    assert!(again == whole, "分层渲染之后整页的瓦片变了");
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0);
    let (version, _) = engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [first], "matrix": [1, 0, 0, 1, 80, 0] }),
        )
        .await;
    assert_eq!(version, 1);
    // 改完之后，第一个色块原来的地方空了，对象层里它在新的位置上
    let moved = tile(
        &mut engine,
        Some(json!({ "mode": "only", "objectIds": [first] })),
    )
    .await;
    assert_eq!(pixel(&moved, FIRST.0, FIRST.1), NOTHING);
    assert!(is_ink(pixel(&moved, SECOND.0, SECOND.1)));
}

/// `doc.open` 的失败用《接口协议》第 8 节的错误码区分。
/// 本机的 OCR 模型和 ONNX Runtime（`models/fetch-models.ps1` 下载的）；不全就是 `None`，识别的测试跳过。
fn ocr_models() -> Option<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../models");
    [
        "manifest.json",
        "onnxruntime/onnxruntime.dll",
        "ocr/PP-OCRv5_mobile_det.onnx",
        "ocr/en_PP-OCRv5_mobile_rec.onnx",
        "ocr/ppocrv5_en_dict.txt",
    ]
    .iter()
    .all(|file| dir.join(file).is_file())
    .then_some(dir)
}

#[tokio::test]
async fn a_page_is_recognized_in_the_background_while_other_requests_go_on() {
    let Some(models) = ocr_models() else {
        eprintln!("跳过：本机没有 OCR 模型（先运行 models/fetch-models.ps1）");
        return;
    };
    let models = models.to_string_lossy().into_owned();
    let mut engine = Engine::start_with(None, &[("MAGPDF_MODELS_DIR", &models)]).await;
    engine.hello().await;
    let dir = TempDir::new("ocr");
    let path = dir.join("扫描件.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": 595.0, "height": 842.0 }),
        )
        .await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = opened["docId"].as_u64().unwrap();
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "text",
                "params": { "content": "INVOICE 20261209", "size": 28 }, "at": [60, 120],
            }),
        )
        .await;

    let request = json!({ "docId": doc_id, "pageId": 0, "language": "english" });
    let ocr = engine.send(method::OCR_PAGE, request.clone()).await;
    // 引擎一次只识别一页；识别在后台进行，后面的文档请求不用等它
    let busy = engine.call_err(method::OCR_PAGE, request).await;
    assert_eq!(busy["code"], ErrorCode::OcrBusy.code(), "{busy}");
    let listed = engine
        .send(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 0 }))
        .await;
    let (listed_at, objects) = engine.response(listed).await;
    assert!(objects.is_ok());
    let (ocr_at, result) = engine.response(ocr).await;
    let result = result.unwrap_or_else(|error| panic!("ocr.page 失败：{error}"));
    assert!(
        listed_at <= ocr_at,
        "识别期间 obj.list 也该有应答，不必等识别做完"
    );

    assert_eq!(
        (
            &result["docId"],
            &result["pageId"],
            &result["version"],
            &result["language"]
        ),
        (&json!(doc_id), &json!(0), &json!(1), &json!("english")),
        "{result}"
    );
    let lines = result["lines"].as_array().unwrap();
    let line = lines
        .iter()
        .find(|line| line["text"].as_str().unwrap().contains("INVOICE"))
        .unwrap_or_else(|| panic!("没有认出放上去的那行字：{result}"));
    assert!(
        line["text"].as_str().unwrap().contains("20261209"),
        "{line}"
    );
    // 行框是页面坐标（pt，左上角为原点，y 向下）。`comp.place` 的 `at` 是 PDF 用户空间（y 向上）里
    // 文字的左上角，换成页面坐标是 (60, 842 - 120)
    let quad = line["quad"].as_array().unwrap();
    let xs: Vec<f64> = quad.iter().map(|p| p[0].as_f64().unwrap()).collect();
    let ys: Vec<f64> = quad.iter().map(|p| p[1].as_f64().unwrap()).collect();
    let left = xs.iter().copied().fold(f64::MAX, f64::min);
    let top = ys.iter().copied().fold(f64::MAX, f64::min);
    let bottom = ys.iter().copied().fold(f64::MIN, f64::max);
    assert!((50.0..70.0).contains(&left), "{line}");
    assert!((712.0..732.0).contains(&top), "{line}");
    assert!(
        bottom - top > 14.0 && bottom - top < 42.0,
        "字号 28 pt 的一行：{line}"
    );

    // 识别结果原样交回去写成文字层
    let layer_lines: Vec<Value> = lines
        .iter()
        .map(|line| json!({ "text": line["text"], "quad": line["quad"] }))
        .collect();
    let (version, _) = engine
        .edit(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 1, "pageId": 0, "language": "english",
                "lines": layer_lines,
            }),
        )
        .await;
    assert_eq!(version, 2);
    let objects = engine.objects(doc_id).await;
    assert_eq!(objects.last().unwrap()["ocrText"], true, "{objects:?}");

    let missing = engine
        .call_err(
            method::OCR_PAGE,
            json!({ "docId": doc_id, "pageId": 9, "language": "mixed" }),
        )
        .await;
    assert_eq!(
        missing["code"],
        ErrorCode::InvalidArgument.code(),
        "{missing}"
    );
}

/// 识别缓存（方案 6.2 第 5 步）：同一页再识别一次直接用缓存，结果一样；关掉重新打开、另存为之后也命中；页面改了
/// 不命中；清空之后重新识别。
#[tokio::test]
async fn recognized_pages_come_from_the_cache_next_time() {
    let Some(models) = ocr_models() else {
        eprintln!("跳过：本机没有 OCR 模型（先运行 models/fetch-models.ps1）");
        return;
    };
    let models = models.to_string_lossy().into_owned();
    let mut engine = Engine::start_with(None, &[("MAGPDF_MODELS_DIR", &models)]).await;
    engine.hello().await;
    let dir = TempDir::new("ocr-cache-e2e");
    let path = dir.join("扫描件.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": 595.0, "height": 842.0 }),
        )
        .await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = opened["docId"].as_u64().unwrap();
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "text",
                "params": { "content": "INVOICE 20261209", "size": 28 }, "at": [60, 120],
            }),
        )
        .await;
    let request = json!({ "docId": doc_id, "pageId": 0, "language": "english" });
    let first = engine.call(method::OCR_PAGE, request.clone()).await;
    assert_eq!(first["cached"], false, "{first}");
    assert!(!first["lines"].as_array().unwrap().is_empty(), "{first}");
    let started = Instant::now();
    let again = engine.call(method::OCR_PAGE, request.clone()).await;
    assert_eq!(again["cached"], true, "{again}");
    assert_eq!(again["lines"], first["lines"]);
    assert_eq!(again["version"], 1);
    eprintln!("命中缓存用时 {:?}", started.elapsed());
    let files: Vec<_> = std::fs::read_dir(engine.cache_dir().join("ocr-cache"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");

    // 换个语言不算
    let mixed = engine
        .call(
            method::OCR_PAGE,
            json!({ "docId": doc_id, "pageId": 0, "language": "mixed" }),
        )
        .await;
    assert_eq!(mixed["cached"], false);

    // 存盘、复制成另一个文件再打开：页面图像一样，照样命中
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    let copy = dir.join("复制.pdf");
    std::fs::copy(&path, &copy).unwrap();
    let reopened = engine.call(method::DOC_OPEN, json!({ "path": copy })).await["docId"]
        .as_u64()
        .unwrap();
    let from_copy = engine
        .call(
            method::OCR_PAGE,
            json!({ "docId": reopened, "pageId": 0, "language": "english" }),
        )
        .await;
    assert_eq!(from_copy["cached"], true, "{from_copy}");

    // 页面改了（转 90°）：图像不一样，不命中
    engine
        .edit(
            method::PAGE_ROTATE,
            json!({ "docId": reopened, "baseVersion": 0, "pageIds": [0], "angle": 90 }),
        )
        .await;
    let rotated = engine
        .call(
            method::OCR_PAGE,
            json!({ "docId": reopened, "pageId": 0, "language": "english" }),
        )
        .await;
    assert_eq!(rotated["cached"], false);

    let cleared = engine.call(method::OCR_CLEAR_CACHE, json!({})).await;
    assert_eq!(cleared["files"], 3, "{cleared}");
    assert!(cleared["bytes"].as_u64().unwrap() > 0);
    let after = engine.call(method::OCR_PAGE, request).await;
    assert_eq!(after["cached"], false, "清空之后重新识别");
}

/// OCR 文字层（方案 6.2 第 4 步）：`ocr.applyLayer` 是一步修改，写出来的对象标成 `ocrText`、点不中；
/// 同一页再写一次是换掉；存盘再打开还认得出来。不用模型，行是直接给的。
#[tokio::test]
async fn an_ocr_text_layer_is_written_replaced_and_kept_across_save() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("ocr-layer");
    let path = dir.join("扫描件.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": 595.0, "height": 842.0 }),
        )
        .await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let line = |text: &str, top: f32| json!({ "text": text, "quad": [[60, top], [300, top], [300, top + 24.0], [60, top + 24.0]] });

    let (version, changed) = engine
        .edit(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "language": "english",
                "lines": [line("BILL OF LADING", 100.0), line("SHIPPER", 140.0)],
            }),
        )
        .await;
    assert_eq!(version, 1);
    assert_eq!(changed["changes"][0]["pageId"], 0, "{changed}");
    let objects = engine.objects(doc_id).await;
    assert_eq!(objects.len(), 1, "{objects:?}");
    let layer = &objects[0];
    assert_eq!(
        (&layer["ocrText"], &layer["pickable"], &layer["kind"]),
        (&json!(true), &json!(false), &json!("form")),
        "{layer}"
    );

    let (version, _) = engine
        .edit(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 1, "pageId": 0, "language": "mixed",
                "lines": [line("PACKING LIST", 100.0)],
            }),
        )
        .await;
    assert_eq!(version, 2);
    let again = engine.objects(doc_id).await;
    assert_eq!(again.len(), 1, "换掉，不是再加一层：{again:?}");
    assert_eq!(again[0]["id"], layer["id"]);

    let empty = engine
        .call_err(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 2, "pageId": 0, "language": "mixed",
                "lines": [line("  ", 100.0)],
            }),
        )
        .await;
    assert_eq!(empty["code"], ErrorCode::InvalidArgument.code(), "{empty}");
    let missing = engine
        .call_err(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 2, "pageId": 3, "language": "mixed",
                "lines": [line("X", 100.0)],
            }),
        )
        .await;
    assert_eq!(
        missing["code"],
        ErrorCode::InvalidArgument.code(),
        "{missing}"
    );
    let stale = engine
        .call_err(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 1, "pageId": 0, "language": "mixed",
                "lines": [line("X", 100.0)],
            }),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::VersionConflict.code(), "{stale}");

    // 几页一起写（保存时自动写入用）：一步修改，已有的文字层换掉
    let (version, _) = engine
        .edit(
            method::OCR_APPLY_LAYERS,
            json!({
                "docId": doc_id, "baseVersion": 2,
                "pages": [{ "pageId": 0, "language": "english", "lines": [line("BILL OF LADING", 100.0)] }],
            }),
        )
        .await;
    assert_eq!(version, 3);
    let batch = engine.objects(doc_id).await;
    assert_eq!(batch.len(), 1, "{batch:?}");
    assert_eq!(batch[0]["id"], layer["id"]);
    for pages in [
        json!([]),
        json!([{ "pageId": 3, "language": "mixed", "lines": [line("X", 100.0)] }]),
    ] {
        let refused = engine
            .call_err(
                method::OCR_APPLY_LAYERS,
                json!({ "docId": doc_id, "baseVersion": 3, "pages": pages }),
            )
            .await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{refused}"
        );
    }

    let saved_as = dir.join("可搜索.pdf");
    engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "path": saved_as }),
        )
        .await;
    engine.event(event::DOC_SAVED).await;
    let reopened = engine
        .call(method::DOC_OPEN, json!({ "path": saved_as }))
        .await;
    let kept = engine.objects(reopened["docId"].as_u64().unwrap()).await;
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["ocrText"], true, "{kept:?}");
}

/// 旋转页面（`page.rotate`）：显示宽高对调，`doc.changed` 的 `pagesChanged` 为真；撤销转回来；角度不是 90 的倍数、
/// 页不存在时拒绝；转整圈什么也不做。
#[tokio::test]
async fn pages_are_rotated_and_rotation_is_undone() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("struct-page-rotate.pdf") }),
        )
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    async fn page(engine: &mut Engine, doc_id: u64, page_id: u32) -> Value {
        engine
            .call(
                method::DOC_SNAPSHOT,
                json!({ "docId": doc_id, "pageIds": [page_id] }),
            )
            .await["pages"][0]
            .clone()
    }
    let before = page(&mut engine, doc_id, 1).await;
    assert_eq!(before["rotate"], 180);

    let (version, changed) = engine
        .edit(
            method::PAGE_ROTATE,
            json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [1], "angle": 90 }),
        )
        .await;
    assert_eq!(version, 1);
    assert_eq!(changed["pagesChanged"], true);
    assert_eq!(changed["changes"][0]["pageId"], 1);
    // 事件带着变了之后的页面列表，界面不用再问
    assert_eq!(changed["pages"][1]["width"], before["height"]);
    assert_eq!(changed["pages"].as_array().unwrap().len(), 3);
    let after = page(&mut engine, doc_id, 1).await;
    assert_eq!(after["rotate"], 270);
    assert_eq!(
        (&after["width"], &after["height"]),
        (&before["height"], &before["width"])
    );
    let other = page(&mut engine, doc_id, 0).await;
    assert_eq!(other["rotate"], 90, "别的页不动");

    let (_, undone) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(undone["pagesChanged"], true);
    assert_eq!(page(&mut engine, doc_id, 1).await["rotate"], 180);

    let full_turn = engine
        .call(
            method::PAGE_ROTATE,
            json!({ "docId": doc_id, "baseVersion": 2, "pageIds": [0], "angle": -360 }),
        )
        .await;
    assert_eq!(full_turn["version"], 2, "转整圈版本号不变");
    for (params, what) in [
        (
            json!({ "docId": doc_id, "baseVersion": 2, "pageIds": [0], "angle": 45 }),
            "角度",
        ),
        (
            json!({ "docId": doc_id, "baseVersion": 2, "pageIds": [7], "angle": 90 }),
            "页",
        ),
        (
            json!({ "docId": doc_id, "baseVersion": 2, "pageIds": [], "angle": 90 }),
            "空",
        ),
    ] {
        let refused = engine.call_err(method::PAGE_ROTATE, params).await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{what}：{refused}"
        );
    }
}

/// 裁剪页面（`page.setCropBox`）：可见区域和显示宽高跟着变，`pagesChanged` 为真，对象在用户空间里没动；存盘之后
/// 重新打开还是裁过的；撤销回去；`rect` 为 null 取消裁剪；和现在一样什么也不做；太小、页不存在、pageIds 空的拒绝。
#[tokio::test]
async fn pages_are_cropped_and_crop_is_undone() {
    let dir = TempDir::new("crop-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("struct-page-rotate.pdf") }),
        )
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    async fn page(engine: &mut Engine, doc_id: u64, page_id: u32) -> Value {
        engine
            .call(
                method::DOC_SNAPSHOT,
                json!({ "docId": doc_id, "pageIds": [page_id] }),
            )
            .await["pages"][0]
            .clone()
    }
    let numbers = |value: &Value| -> Vec<f64> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|v| (v.as_f64().unwrap() * 100.0).round() / 100.0)
            .collect()
    };
    let before = page(&mut engine, doc_id, 1).await;
    assert_eq!(before["rotate"], 180);
    let list = json!({ "docId": doc_id, "pageId": 1 });
    let objects = engine.call(method::OBJ_LIST, list.clone()).await;
    let [l, b, r, t] = numbers(&before["cropBox"])[..] else {
        panic!("{before}")
    };
    let inner = [l + 10.0, b + 20.0, r - 30.0, t - 40.0];

    let (version, changed) = engine
        .edit(
            method::PAGE_SET_CROP_BOX,
            json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [1], "rect": inner }),
        )
        .await;
    assert_eq!(version, 1);
    assert_eq!(changed["pagesChanged"], true);
    assert_eq!(changed["changes"][0]["pageId"], 1);
    let after = page(&mut engine, doc_id, 1).await;
    assert_eq!(numbers(&after["cropBox"]), inner.to_vec());
    let width = |info: &Value| info["width"].as_f64().unwrap().round();
    let height = |info: &Value| info["height"].as_f64().unwrap().round();
    assert_eq!(width(&after), width(&before) - 40.0);
    assert_eq!(height(&after), height(&before) - 60.0);
    assert_eq!(
        changed["pages"][1]["width"], after["width"],
        "事件带着新的显示宽高"
    );
    assert_eq!(
        engine.call(method::OBJ_LIST, list).await,
        objects,
        "对象在用户空间里没动"
    );

    let saved = dir.join("裁剪.pdf");
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id, "path": saved }))
        .await;
    engine.event(event::DOC_SAVED).await;
    let reopened = engine
        .call(method::DOC_OPEN, json!({ "path": saved }))
        .await["docId"]
        .as_u64()
        .unwrap();
    let kept = page(&mut engine, reopened, 1).await;
    assert_eq!(
        numbers(&kept["cropBox"]),
        inner.to_vec(),
        "存盘之后还是裁过的"
    );
    assert_eq!(kept["rotate"], 180);

    let (_, undone) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(undone["pagesChanged"], true);
    assert_eq!(
        numbers(&page(&mut engine, doc_id, 1).await["cropBox"]),
        vec![l, b, r, t]
    );

    let same = engine
        .call(
            method::PAGE_SET_CROP_BOX,
            json!({ "docId": doc_id, "baseVersion": 2, "pageIds": [1], "rect": [l, b, r, t] }),
        )
        .await;
    assert_eq!(same["version"], 2, "和现在一样版本号不变");

    engine
        .edit(
            method::PAGE_SET_CROP_BOX,
            json!({ "docId": doc_id, "baseVersion": 2, "pageIds": [1], "rect": inner }),
        )
        .await;
    let (version, _) = engine
        .edit(
            method::PAGE_SET_CROP_BOX,
            json!({ "docId": doc_id, "baseVersion": 3, "pageIds": [1], "rect": null }),
        )
        .await;
    assert_eq!(version, 4);
    assert_eq!(
        numbers(&page(&mut engine, doc_id, 1).await["cropBox"]),
        vec![l, b, r, t],
        "取消裁剪回到整个 MediaBox"
    );

    for (params, what) in [
        (
            json!({ "docId": doc_id, "baseVersion": 4, "pageIds": [1], "rect": [l, b, l + 1.0, t] }),
            "太窄",
        ),
        (
            json!({ "docId": doc_id, "baseVersion": 4, "pageIds": [7], "rect": inner }),
            "页",
        ),
        (
            json!({ "docId": doc_id, "baseVersion": 4, "pageIds": [], "rect": inner }),
            "空",
        ),
    ] {
        let refused = engine.call_err(method::PAGE_SET_CROP_BOX, params).await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{what}：{refused}"
        );
    }
}

/// 删除页面（`page.delete`）：`doc.changed` 带着删过之后的页面列表，留下的页编号不变；删掉的页问不到、
/// 上面的对象改不了；撤销放回原处；不能删掉全部页面。存盘之后重新打开只有留下的页。
#[tokio::test]
async fn pages_are_deleted_and_deletion_is_undone() {
    let dir = TempDir::new("pages-e2e");
    let file = dir.join("rotate.pdf");
    std::fs::copy(sample("struct-page-rotate.pdf"), &file).unwrap();
    let path = file.to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let on_middle = engine
        .call(
            method::OBJ_LIST,
            json!({ "docId": doc_id, "pageId": 1, "offset": 0, "limit": 100 }),
        )
        .await[0]["id"]
        .clone();

    let (version, changed) = engine
        .edit(
            method::PAGE_DELETE,
            json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [1] }),
        )
        .await;
    assert_eq!(version, 1);
    assert_eq!(changed["pagesChanged"], true);
    assert_eq!(changed["changes"], json!([]));
    let ids = |pages: &Value| -> Vec<(u64, u64)> {
        pages
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["pageId"].as_u64().unwrap(), p["index"].as_u64().unwrap()))
            .collect()
    };
    assert_eq!(ids(&changed["pages"]), vec![(0, 0), (2, 1)]);
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(ids(&snapshot["pages"]), vec![(0, 0), (2, 1)]);
    let detail = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [2] }),
        )
        .await;
    assert_eq!(detail["pages"][0]["index"], 1);
    assert_eq!(detail["pages"][0]["rotate"], 270);
    for (method, params) in [
        (
            method::OBJ_LIST,
            json!({ "docId": doc_id, "pageId": 1, "offset": 0, "limit": 10 }),
        ),
        (
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [1] }),
        ),
        (
            method::EDIT_TRANSFORM,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": [on_middle], "matrix": [1, 0, 0, 1, 5, 0] }),
        ),
        (
            method::PAGE_DELETE,
            json!({ "docId": doc_id, "baseVersion": 1, "pageIds": [0, 2] }),
        ),
    ] {
        let refused = engine.call_err(method, params).await;
        assert!(refused["code"].as_i64().unwrap() > 0, "{method}：{refused}");
    }
    let all = engine
        .call_err(
            method::PAGE_DELETE,
            json!({ "docId": doc_id, "baseVersion": 1, "pageIds": [0, 2] }),
        )
        .await;
    assert_eq!(all["code"], ErrorCode::InvalidArgument.code());
    assert_eq!(all["message"], "不能删掉全部页面");

    let (_, undone) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(ids(&undone["pages"]), vec![(0, 0), (1, 1), (2, 2)]);
    engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;

    engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "mode": "incremental" }),
        )
        .await;
    engine.event(event::DOC_SAVED).await;
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let reopened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    assert_eq!(reopened["pageCount"], 2);
    let doc_id = reopened["docId"].as_u64().unwrap();
    let pages = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [0, 1] }),
        )
        .await;
    let rotations: Vec<_> = pages["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["rotate"].clone())
        .collect();
    assert_eq!(rotations, vec![json!(90), json!(270)], "删掉的是中间那页");
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    std::fs::remove_file(&file).unwrap();
    std::fs::remove_dir(&dir).unwrap();
}

/// 插入空白页（`page.insert`）：新页排在第 `at` 页、编号是新的，能改；尺寸、位置不对报 3005；撤销拿掉、重做放回；
/// 存盘之后重新打开是四页、第 2 页是空白的。
#[tokio::test]
async fn blank_pages_are_inserted() {
    let dir = TempDir::new("insert-e2e");
    let file = dir.join("rotate.pdf");
    std::fs::copy(sample("struct-page-rotate.pdf"), &file).unwrap();
    let path = file.to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let blank = json!({ "blank": { "width": 400, "height": 300 } });
    let ids = |pages: &Value| -> Vec<u64> {
        pages
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["pageId"].as_u64().unwrap())
            .collect()
    };
    let (_, changed) = engine
        .edit(
            method::PAGE_INSERT,
            json!({ "docId": doc_id, "baseVersion": 0, "at": 1, "source": blank }),
        )
        .await;
    assert_eq!(changed["pagesChanged"], true);
    assert_eq!(ids(&changed["pages"]), vec![0, 3, 1, 2]);
    let inserted = &changed["pages"][1];
    assert_eq!(inserted["width"], 400.0);
    assert_eq!(inserted["height"], 300.0);
    assert_eq!(inserted["fidelity"], "ok", "自己建的页不用校验");
    for params in [
        json!({ "docId": doc_id, "baseVersion": 1, "at": 5, "source": blank }),
        json!({ "docId": doc_id, "baseVersion": 1, "at": 0,
                "source": { "blank": { "width": 1, "height": 300 } } }),
    ] {
        let refused = engine.call_err(method::PAGE_INSERT, params).await;
        assert_eq!(refused["code"], ErrorCode::InvalidArgument.code());
    }
    let (_, undone) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(ids(&undone["pages"]), vec![0, 1, 2]);
    let (_, redone) = engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(ids(&redone["pages"]), vec![0, 3, 1, 2]);

    engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "mode": "incremental" }),
        )
        .await;
    engine.event(event::DOC_SAVED).await;
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let reopened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    assert_eq!(reopened["pageCount"], 4);
    let doc_id = reopened["docId"].as_u64().unwrap();
    let pages = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [0, 1, 2, 3] }),
        )
        .await;
    let shapes: Vec<_> = pages["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["width"].clone(), p["rotate"].clone()))
        .collect();
    assert_eq!(
        shapes[1],
        (json!(400.0), json!(0)),
        "第 2 页是插进去的空白页"
    );
    assert_eq!(shapes[2].1, json!(180), "原来的第 2 页往后挪了");
    let objects = engine
        .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 1 }))
        .await;
    assert_eq!(
        objects.as_array().map(Vec::len),
        Some(0),
        "空白页上没有对象"
    );
}

/// 点名校验一页，等这一页的结论：(`status`, `reason`)。
async fn fidelity_verdict(engine: &mut Engine, doc: u64, page: u64) -> (Value, Value) {
    engine
        .call(
            method::FIDELITY_CHECK,
            json!({ "docId": doc, "pageIds": [page] }),
        )
        .await;
    loop {
        let (_, result) = engine.event(event::FIDELITY_RESULT).await;
        if result["docId"] == doc && result["pageId"] == page {
            return (result["status"].clone(), result["reason"].clone());
        }
    }
}

/// 从别的文件插入页面（`page.insert` 的 `file`）：插进来的页按那份文件校验；文件不存在报 2001；撤销拿掉。
#[tokio::test]
async fn pages_are_inserted_from_another_file() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("struct-page-rotate.pdf") }),
        )
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let source = json!({ "file": { "path": sample("freight-bl-composite.pdf"), "pages": [0] } });
    let (_, changed) = engine
        .edit(
            method::PAGE_INSERT,
            json!({ "docId": doc_id, "baseVersion": 0, "at": 3, "source": source }),
        )
        .await;
    let pages = changed["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 4);
    assert_eq!(pages[3]["pageId"], 3);
    let objects = engine
        .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 3 }))
        .await;
    assert!(
        !objects.as_array().unwrap().is_empty(),
        "插进来的页上有对象"
    );
    // 保真校验和那份文件原来的样子比：结论和直接打开它的第 1 页一样
    let imported = fidelity_verdict(&mut engine, doc_id, 3).await;
    let direct = engine.open("freight-bl-composite.pdf").await;
    assert_eq!(imported, fidelity_verdict(&mut engine, direct, 0).await);

    let missing = engine
        .call_err(
            method::PAGE_INSERT,
            json!({ "docId": doc_id, "baseVersion": 1, "at": 0,
                    "source": { "file": { "path": sample("no-such-file.pdf") } } }),
        )
        .await;
    assert_eq!(missing["code"], ErrorCode::FileNotFound.code());
    assert_eq!(missing["message"], "要插入的文件不存在");
    let (_, undone) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(undone["pages"].as_array().unwrap().len(), 3);
}

/// 提取页面（`page.extract`）：按给的先后存成新文件，版本号不变；不能存到正开着的文档上；页不存在报 3005。
#[tokio::test]
async fn pages_are_extracted_to_a_new_file() {
    let dir = TempDir::new("extract-e2e");
    let source = dir.join("rotate.pdf");
    std::fs::copy(sample("struct-page-rotate.pdf"), &source).unwrap();
    let source = source.to_string_lossy().into_owned();
    let target = dir.join("extracted.pdf").to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": source }))
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let result = engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [2, 0], "path": target }),
        )
        .await;
    assert_eq!(result["title"], "extracted.pdf");
    assert_eq!(
        result["bytes"].as_u64(),
        Some(std::fs::metadata(&target).unwrap().len())
    );
    for (params, what) in [
        (
            json!({ "docId": doc_id, "pageIds": [0], "path": source }),
            "正开着的文档",
        ),
        (
            json!({ "docId": doc_id, "pageIds": [7], "path": target }),
            "没有的页",
        ),
        (
            json!({ "docId": doc_id, "pageIds": [], "path": target }),
            "空的",
        ),
    ] {
        let refused = engine.call_err(method::PAGE_EXTRACT, params).await;
        assert_eq!(refused["code"], ErrorCode::InvalidArgument.code(), "{what}");
    }

    let extracted = engine
        .call(method::DOC_OPEN, json!({ "path": target }))
        .await;
    assert_eq!(extracted["pageCount"], 2);
    let extracted_id = extracted["docId"].as_u64().unwrap();
    let pages = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": extracted_id, "pageIds": [0, 1] }),
        )
        .await;
    let rotations: Vec<_> = pages["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["rotate"].clone())
        .collect();
    assert_eq!(
        rotations,
        vec![json!(270), json!(90)],
        "按给的先后：原来的第 3 页、第 1 页"
    );
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0, "提取不是修改");
}

/// 打印用 `page.extract` 取要打的页：页号可以重复、可以倒着给（范围写成 `1-3, 2`、`5-3`），按给的先后一页一页取，
/// 重复的页取两份。
#[tokio::test]
async fn duplicate_and_reversed_page_ids_are_extracted_in_the_given_order() {
    let dir = TempDir::new("extract-dup-e2e");
    let source = dir.join("rotate.pdf");
    std::fs::copy(sample("struct-page-rotate.pdf"), &source).unwrap();
    let source = source.to_string_lossy().into_owned();
    let target = dir.join("extracted.pdf").to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": source }))
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    // 三页的 /Rotate 依次是 90、180、270；倒着、重复的页号
    let result = engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [2, 1, 1, 0, 2, 2], "path": target }),
        )
        .await;
    assert_eq!(
        result["bytes"].as_u64(),
        Some(std::fs::metadata(&target).unwrap().len())
    );
    let extracted = engine
        .call(method::DOC_OPEN, json!({ "path": target }))
        .await;
    assert_eq!(extracted["pageCount"], 6, "重复的页取几次就有几页");
    let extracted_id = extracted["docId"].as_u64().unwrap();
    let pages = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": extracted_id, "pageIds": [0, 1, 2, 3, 4, 5] }),
        )
        .await;
    let rotations: Vec<_> = pages["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["rotate"].clone())
        .collect();
    assert_eq!(
        rotations,
        vec![
            json!(270),
            json!(180),
            json!(180),
            json!(90),
            json!(270),
            json!(270)
        ],
        "按给的先后，重复的页各取一份"
    );
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0, "提取不是修改");
}

/// 挪页（`page.move`）：`doc.changed` 带着新的先后，页面编号不变；位置没变不推送；挪不到页数之外；撤销回原来的先后。
#[tokio::test]
async fn pages_are_moved_and_moved_back() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("struct-page-rotate.pdf") }),
        )
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let order = |pages: &Value| -> Vec<u64> {
        pages
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["pageId"].as_u64().unwrap())
            .collect()
    };
    let (_, changed) = engine
        .edit(
            method::PAGE_MOVE,
            json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [2], "to": 0 }),
        )
        .await;
    assert_eq!(changed["pagesChanged"], true);
    assert_eq!(order(&changed["pages"]), vec![2, 0, 1]);
    let same = engine
        .call(
            method::PAGE_MOVE,
            json!({ "docId": doc_id, "baseVersion": 1, "pageIds": [2], "to": 0 }),
        )
        .await;
    assert_eq!(same["version"], 1, "位置没变版本号不变");
    let refused = engine
        .call_err(
            method::PAGE_MOVE,
            json!({ "docId": doc_id, "baseVersion": 1, "pageIds": [0], "to": 3 }),
        )
        .await;
    assert_eq!(refused["code"], ErrorCode::InvalidArgument.code());
    let (_, undone) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(order(&undone["pages"]), vec![0, 1, 2]);
}

/// 页面面板的缩略图（`render.thumbnail`）：放进给的框里、保持页面比例，是 PNG；页面改了缩略图跟着变。
#[tokio::test]
async fn thumbnails_fit_the_box_and_follow_edits() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let opened = engine
        .call(
            method::DOC_OPEN,
            json!({ "path": sample("freight-bl-composite.pdf") }),
        )
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    let page = &snapshot["pages"][0];
    let aspect = page["width"].as_f64().unwrap() / page["height"].as_f64().unwrap();
    async fn thumbnail(engine: &mut Engine, doc_id: u64) -> Value {
        engine
            .call(
                method::RENDER_THUMBNAIL,
                json!({ "docId": doc_id, "pageId": 0, "width": 120, "height": 160 }),
            )
            .await
    }
    let before = thumbnail(&mut engine, doc_id).await;
    let (width, height) = (
        before["width"].as_u64().unwrap(),
        before["height"].as_u64().unwrap(),
    );
    assert!(width <= 120 && height <= 160 && (width == 120 || height == 160));
    assert!((width as f64 / height as f64 - aspect).abs() < 0.02);
    let png = STANDARD.decode(before["png"].as_str().unwrap()).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    assert_eq!(before["pageId"], 0);

    engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "THUMB-1" }, "at": [100, 300],
            }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;
    let after = thumbnail(&mut engine, doc_id).await;
    assert_ne!(after["png"], before["png"], "页面改了，缩略图跟着变");

    let too_big = engine
        .call_err(
            method::RENDER_THUMBNAIL,
            json!({ "docId": doc_id, "pageId": 0, "width": 0, "height": 2000 }),
        )
        .await;
    assert_eq!(too_big["code"], ErrorCode::InvalidArgument.code());
    let missing = engine
        .call_err(
            method::RENDER_THUMBNAIL,
            json!({ "docId": doc_id, "pageId": 99, "width": 100, "height": 100 }),
        )
        .await;
    assert_eq!(missing["code"], ErrorCode::InvalidArgument.code());
}

/// 页面上一块的颜色（`render.region` 的图，左上角为原点）。
fn region_rgb(image: &image::RgbaImage, x: u32, y: u32) -> [u8; 3] {
    let [r, g, b, _] = image.get_pixel(x, y).0;
    [r, g, b]
}

/// 四个数的区域（`[左, 下, 右, 上]`）和期望的一样。
#[track_caller]
fn assert_rect(value: &Value, expected: [f64; 4], what: &str) {
    let numbers: Vec<f64> = value
        .as_array()
        .unwrap_or_else(|| panic!("{what}：应该是数组：{value}"))
        .iter()
        .map(|number| number.as_f64().expect("rect 的分量是数"))
        .collect();
    assert!(
        numbers.len() == 4
            && numbers
                .iter()
                .zip(expected)
                .all(|(got, want)| (got - want).abs() < 0.01),
        "{what}：应该是 {expected:?}，实际是 {value}"
    );
}

/// 提取印章用的 `render.region`（《接口协议》12.3）：页面上的一块按给定分辨率画成 PNG，是页面显示出来的样子
/// （含批注、白底不透明），伸出页面的部分裁掉、应答里的 `rect` 是裁过之后的；没保存的修改也画上；
/// 只读：不推 `doc.changed`，版本号和撤销历史都不变；不合法的参数都是 3005，说得出是哪里不合法。
#[tokio::test]
async fn render_region_draws_one_block_of_the_page_and_leaves_the_document_alone() {
    const WHITE: [u8; 3] = [255, 255, 255];
    const RED: [u8; 3] = [255, 0, 0];
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("region-e2e");
    // A4：红块 (100..200, 100..160)、蓝块 (300..400, 300..400)；第一页上还有一个绿色的批注 [300 700 400 750]
    let path = write_pages_pdf(
        &dir,
        "region.pdf",
        &[(
            "[0 0 595.28 841.89]",
            "1 0 0 rg 100 100 100 60 re f\n0 0 1 rg 300 300 100 100 re f",
        )],
        Some("0 0.6 0 rg 0 0 100 50 re f"),
    );
    let doc_id = open_path(&mut engine, &path).await;

    async fn region(engine: &mut Engine, doc_id: u64, rect: [f64; 4], dpi: u32) -> Value {
        engine
            .call(
                method::RENDER_REGION,
                json!({ "docId": doc_id, "pageId": 0, "rect": rect, "dpi": dpi }),
            )
            .await
    }
    /// 文档的版本号、页面形状和撤销历史：画区域前后都不该变的东西。
    async fn state(engine: &mut Engine, doc_id: u64) -> (Value, Value) {
        let snapshot = engine
            .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
            .await;
        let history = engine
            .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
            .await;
        (snapshot, history)
    }

    // 页面里的一块：红块在 x 20..220、y 20..140（页面上下翻过来：这一块的顶边 170 在图的最上面）
    let red = region(&mut engine, doc_id, [90.0, 90.0, 210.0, 170.0], 144).await;
    let mut keys: Vec<&str> = red
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["height", "pageId", "png", "rect", "width"]);
    assert_eq!(red["pageId"], 0);
    assert_rect(
        &red["rect"],
        [90.0, 90.0, 210.0, 170.0],
        "要的一块在页面里面，原样回来",
    );
    assert_eq!(
        (red["width"].as_u64(), red["height"].as_u64()),
        (Some(240), Some(160))
    );
    let image = preview_image(&red);
    assert_eq!(image.dimensions(), (240, 160));
    assert_rgb_near(region_rgb(&image, 120, 80), RED, "红块");
    assert_rgb_near(region_rgb(&image, 10, 10), WHITE, "红块外面是白的");
    assert_rgb_near(region_rgb(&image, 230, 150), WHITE, "红块外面是白的");
    assert!(image.pixels().all(|pixel| pixel.0[3] == 255), "白底不透明");

    // 批注也画上：绿色的批注盖在 [300 700 400 750]，这一块是 [290 690 410 760]
    let stamp = region(&mut engine, doc_id, [290.0, 690.0, 410.0, 760.0], 72).await;
    let image = preview_image(&stamp);
    assert_eq!(image.dimensions(), (120, 70));
    assert_rgb_near(region_rgb(&image, 60, 35), [0, 153, 0], "批注");
    assert_rgb_near(region_rgb(&image, 5, 5), WHITE, "批注外面");

    // 伸出页面的部分裁掉，应答里是裁过之后的
    let corner = region(&mut engine, doc_id, [-100.0, -100.0, 50.0, 50.0], 72).await;
    assert_rect(&corner["rect"], [0.0, 0.0, 50.0, 50.0], "裁到页面里");
    assert_eq!(
        (corner["width"].as_u64(), corner["height"].as_u64()),
        (Some(50), Some(50))
    );
    assert_eq!(preview_image(&corner).dimensions(), (50, 50));

    // 没保存的修改也画上：把红块往右挪 100 pt（不保存）
    let objects = engine.objects(doc_id).await;
    let red_id = objects
        .iter()
        .find(|object| {
            let [left, bottom, ..] = bbox(object);
            (left - 100.0).abs() < 1.0 && (bottom - 100.0).abs() < 1.0
        })
        .expect("红块在对象列表里")["id"]
        .as_u64()
        .unwrap();
    let (version, _) = engine
        .edit(
            method::EDIT_TRANSFORM,
            json!({
                "docId": doc_id, "baseVersion": 0, "ids": [red_id],
                "matrix": [1, 0, 0, 1, 100, 0], "clipFollows": true,
            }),
        )
        .await;
    assert_eq!(version, 1);
    let after_edit = state(&mut engine, doc_id).await;
    let moved = region(&mut engine, doc_id, [90.0, 90.0, 310.0, 170.0], 72).await;
    let image = preview_image(&moved);
    assert_eq!(image.dimensions(), (220, 80));
    assert_rgb_near(region_rgb(&image, 60, 40), WHITE, "红块离开了原来的地方");
    assert_rgb_near(region_rgb(&image, 160, 40), RED, "没保存的修改也画上了");

    // 只读：版本号、页面、撤销历史都没变，也没有推 `doc.changed`
    region(&mut engine, doc_id, [0.0, 0.0, 595.28, 841.89], 72).await;
    assert_eq!(state(&mut engine, doc_id).await, after_edit);
    engine.call(method::SESSION_PING, json!({ "t": 1 })).await;
    assert!(
        !engine
            .events
            .iter()
            .any(|(_, name, _)| name == event::DOC_CHANGED),
        "画区域不该推 doc.changed：{:?}",
        engine.events
    );

    // 不合法的参数：都是 3005，说法里写明是哪里不合法；引擎照常
    let ok = json!([10, 10, 60, 60]);
    let bad: [(&str, Value, &str); 14] = [
        ("分辨率 0", json!({ "rect": ok, "dpi": 0 }), "分辨率"),
        ("分辨率 35", json!({ "rect": ok, "dpi": 35 }), "分辨率"),
        ("分辨率 1201", json!({ "rect": ok, "dpi": 1201 }), "分辨率"),
        (
            "坐标只有三个",
            json!({ "rect": [10, 10, 60], "dpi": 72 }),
            "参数不合法",
        ),
        (
            "坐标是 null",
            json!({ "rect": [10, null, 60, 60], "dpi": 72 }),
            "参数不合法",
        ),
        (
            "左右颠倒",
            json!({ "rect": [60, 10, 10, 60], "dpi": 72 }),
            "颠倒",
        ),
        (
            "宽是 0",
            json!({ "rect": [10, 10, 10, 60], "dpi": 72 }),
            "不到 1 pt",
        ),
        (
            "整块在页面外面",
            json!({ "rect": [1000, 1000, 1100, 1100], "dpi": 72 }),
            "页面外面",
        ),
        (
            "太大了",
            json!({ "rect": [0, 0, 595.28, 841.89], "dpi": 1200 }),
            "这一块太大了",
        ),
        ("没有分辨率", json!({ "rect": ok }), "参数不合法"),
        (
            "多出来的字段",
            json!({ "rect": ok, "dpi": 72, "extra": 1 }),
            "参数不合法",
        ),
        (
            "页不存在",
            json!({ "pageId": 99, "rect": ok, "dpi": 72 }),
            "参数不合法",
        ),
        (
            "文档不存在",
            json!({ "docId": doc_id + 100, "rect": ok, "dpi": 72 }),
            "参数不合法",
        ),
        (
            "两个都不对",
            json!({ "rect": [60, 10, 10, 60], "dpi": 0 }),
            "分辨率",
        ),
    ];
    for (what, params, mentions) in bad {
        let mut full = json!({ "docId": doc_id, "pageId": 0 });
        full.as_object_mut()
            .unwrap()
            .extend(params.as_object().unwrap().clone());
        let error = engine.call_err(method::RENDER_REGION, full).await;
        assert_eq!(
            error["code"],
            ErrorCode::InvalidArgument.code(),
            "{what}：{error}"
        );
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains(mentions),
            "{what}：说法是“{message}”，应该提到“{mentions}”"
        );
    }
    // 刚好 1 pt 见方的可以；出过错之后也照常画
    let tiny = region(&mut engine, doc_id, [10.0, 10.0, 11.0, 11.0], 72).await;
    assert_eq!(
        (tiny["width"].as_u64(), tiny["height"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(state(&mut engine, doc_id).await, after_edit);
}

/// 画区域排在瓦片后面：区域在 PDFium 线程空闲时才画，画大图（1600 万像素）和编 PNG 的时候，瓦片请求照样先得到应答、
/// `session.ping` 照样秒回；排着队的区域，文档关了就得到应答（3005），不会一直等下去。
#[tokio::test]
async fn render_region_does_not_hold_up_tiles_and_a_closed_document_answers_the_waiting_ones() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("region-busy-e2e");
    let big = write_pages_pdf(
        &dir,
        "big.pdf",
        &[("[0 0 4000 4000]", "1 0 0 rg 1900 1900 200 200 re f")],
        None,
    );
    let small = write_pages_pdf(
        &dir,
        "small.pdf",
        &[("[0 0 200 100]", "0 0 1 rg 20 20 60 40 re f")],
        None,
    );
    let (big, small) = (
        open_path(&mut engine, &big).await,
        open_path(&mut engine, &small).await,
    );
    // 整页 4000 × 4000 pt、72 dpi：正好 1600 万像素，PDFium 画一次要几十毫秒，编 PNG 更久
    let whole = json!({ "docId": big, "pageId": 0, "rect": [0, 0, 4000, 4000], "dpi": 72 });

    // 两块大的排在前面，再要一块瓦片：瓦片不用等它们（区域在线程空闲时才画，编码在线程外面），
    // 瓦片到的时候，两块大的都还没有应答
    let first = engine.send(method::RENDER_REGION, whole.clone()).await;
    let second = engine.send(method::RENDER_REGION, whole.clone()).await;
    let (_, tile) = engine.render_tile(small, 1.0, 0, 0).await;
    assert_eq!(tile["docId"], small, "{tile}");
    assert!(
        !engine.has_response(first) && !engine.has_response(second),
        "瓦片应该先于两块大区域应答"
    );
    let sent = Instant::now();
    let pong = engine.call(method::SESSION_PING, json!({ "t": 7 })).await;
    assert_eq!(pong["t"], 7);
    // 两块大的编 PNG 在没优化的测试程序里要几秒；ping 要是排在它们后面，就得等那么久。这里留得宽一点，免得机器忙的时候误报
    assert!(
        sent.elapsed() < Duration::from_secs(1),
        "区域排着的时候 ping 用了 {:?}",
        sent.elapsed()
    );
    engine
        .call(method::DOC_CLOSE, json!({ "docId": big }))
        .await;
    drop(engine);

    // 另起一个引擎：三块大的占着 PDFium 线程（每块画几十毫秒），小文档上的区域排在它们后面，这时关掉小文档，
    // 等着的区域得到 3005。先等一小会儿，让三块大的先到 PDFium 线程那里：每个请求在引擎里是另起的任务，
    // 紧接着发的小区域有可能比它们先到，那就被当场画掉了，不是在排着队的时候被关掉的
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let big = open_path(&mut engine, &dir.join("big.pdf").to_string_lossy()).await;
    let small = open_path(&mut engine, &dir.join("small.pdf").to_string_lossy()).await;
    let whole = json!({ "docId": big, "pageId": 0, "rect": [0, 0, 4000, 4000], "dpi": 72 });
    for _ in 0..3 {
        engine.send(method::RENDER_REGION, whole.clone()).await;
    }
    tokio::time::sleep(Duration::from_millis(25)).await;
    let waiting = engine
        .send(
            method::RENDER_REGION,
            json!({ "docId": small, "pageId": 0, "rect": [0, 0, 200, 100], "dpi": 72 }),
        )
        .await;
    let closing = engine
        .send(method::DOC_CLOSE, json!({ "docId": small }))
        .await;
    engine.response(closing).await.1.expect("关得掉");
    let error = engine
        .response(waiting)
        .await
        .1
        .expect_err("文档关了，排着的区域得到的是错误");
    assert_eq!(error["code"], ErrorCode::InvalidArgument.code(), "{error}");
    // 引擎照常
    let pong = engine.call(method::SESSION_PING, json!({ "t": 9 })).await;
    assert_eq!(pong["t"], 9);
}

/// 像素上限经协议走一遍：正好 1600 万像素（4000 × 4000）画得出来，多一行、多一列、分辨率高一点都说“太大了”（3005），
/// 被拒绝的请求马上有应答（没有去分配 230 GB 的位图），引擎照常。
#[tokio::test]
async fn render_region_takes_exactly_the_pixel_limit_and_refuses_one_more_row() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("region-limit-e2e");
    let path = write_pages_pdf(
        &dir,
        "limit.pdf",
        &[
            ("[0 0 4000 4000]", "1 0 0 rg 1990 1990 20 20 re f"),
            ("[0 0 4000 4001]", ""),
            ("[0 0 4001 4000]", ""),
            ("[0 0 14400 14400]", ""),
        ],
        None,
    );
    let doc_id = open_path(&mut engine, &path).await;
    let region = |page: u32, rect: Value, dpi: u32| json!({ "docId": doc_id, "pageId": page, "rect": rect, "dpi": dpi });

    // 正好 1600 万像素
    let exact = engine
        .call(
            method::RENDER_REGION,
            region(0, json!([0, 0, 4000, 4000]), 72),
        )
        .await;
    assert_eq!(
        (exact["width"].as_u64(), exact["height"].as_u64()),
        (Some(4000), Some(4000))
    );
    let image = preview_image(&exact);
    assert_eq!(image.dimensions(), (4000, 4000));
    assert_rgb_near(region_rgb(&image, 2000, 2000), [255, 0, 0], "中间的红方块");
    assert_rgb_near(region_rgb(&image, 10, 10), [255, 255, 255], "白底");
    assert!(image.pixels().all(|pixel| pixel.0[3] == 255), "白底不透明");

    // 多一点：都说太大了，而且马上就有应答
    let started = Instant::now();
    for (what, params) in [
        ("多一行", region(1, json!([0, 0, 4000, 4001]), 72)),
        ("多一列", region(2, json!([0, 0, 4001, 4000]), 72)),
        ("分辨率高一点", region(0, json!([0, 0, 2000, 2001]), 144)),
        (
            "最大的页、最高的分辨率",
            region(3, json!([0, 0, 14400, 14400]), 1200),
        ),
    ] {
        let error = engine.call_err(method::RENDER_REGION, params).await;
        assert_eq!(
            error["code"],
            ErrorCode::InvalidArgument.code(),
            "{what}：{error}"
        );
        assert_eq!(error["message"], "这一块太大了，请调低分辨率", "{what}");
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "四个被拒绝的请求用了 {:?}",
        started.elapsed()
    );
    // 引擎照常
    let pong = engine.call(method::SESSION_PING, json!({ "t": 3 })).await;
    assert_eq!(pong["t"], 3);
}

/// 量时间（发布版才有意义）：
/// `cargo test --release -p magpdf-engine-proc --test e2e render_region_timing -- --ignored --nocapture`。
/// A4 页上 60 × 60 mm 的一块、400 dpi（945 × 945 像素），和整页 A4、400 dpi（接近 1547 万像素）：
/// 从发请求到收到应答，含画、编 PNG、Base64、走管道。不断言快慢。
#[tokio::test]
#[ignore = "只量时间"]
async fn render_region_timing() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("region-time-e2e");
    // 一枚圆形的章（红圈、五角星、一圈字）压在一页有字有线的 A4 上
    let mut content = String::from("0.2 g 0.5 w\n");
    for row in 0..60 {
        content += &format!(
            "BT /F1 9 Tf 40 {} Td (Row {row}: the quick brown fox jumps over the lazy dog 0123456789) Tj ET\n40 {} m 555 {} l S\n",
            800 - row * 12,
            798 - row * 12,
            798 - row * 12
        );
    }
    content += "1 0 0 RG 3 w 300 300 m 300 380 340 420 400 420 c 460 420 500 380 500 300 c 500 220 460 180 400 180 c 340 180 300 220 300 300 c S\n";
    content += "1 0 0 rg 400 390 m 410 330 l 470 330 l 420 300 l 440 240 l 400 280 l 360 240 l 380 300 l 330 330 l 390 330 l f\n";
    content += "BT /F1 14 Tf 1 0 0 rg 330 200 Td (MAGPDF DEMO SEAL) Tj ET\n";
    let path = write_pages_pdf(
        &dir,
        "a4.pdf",
        &[("[0 0 595.28 841.89]", content.as_str())],
        None,
    );
    let doc_id = open_path(&mut engine, &path).await;

    // 60 × 60 mm（170.08 pt）见方，框住章的中间一大块
    let side = 60.0 * 72.0 / 25.4;
    let seal = [320.0, 240.0, 320.0 + side, 240.0 + side];
    let mut times = Vec::new();
    let mut png_bytes = 0;
    for run in 0..11 {
        let started = Instant::now();
        let result = engine
            .call(
                method::RENDER_REGION,
                json!({ "docId": doc_id, "pageId": 0, "rect": seal, "dpi": 400 }),
            )
            .await;
        let elapsed = started.elapsed();
        if run == 0 {
            eprintln!(
                "60 × 60 mm、400 dpi：图 {} × {} 像素",
                result["width"], result["height"]
            );
        }
        png_bytes = result["png"].as_str().unwrap().len();
        times.push(elapsed.as_secs_f64() * 1000.0);
    }
    let first = times.remove(0);
    times.sort_by(f64::total_cmp);
    eprintln!(
        "A4 上 60 × 60 mm、400 dpi：第一次 {first:.0} ms；之后 10 次最快 {:.0} ms，中位数 {:.0} ms，最慢 {:.0} ms；应答里的 PNG（Base64）{png_bytes} 字符",
        times[0],
        times[times.len() / 2],
        times[times.len() - 1]
    );

    let started = Instant::now();
    let page = engine
        .call(
            method::RENDER_REGION,
            json!({ "docId": doc_id, "pageId": 0, "rect": [0, 0, 595.28, 841.89], "dpi": 400 }),
        )
        .await;
    eprintln!(
        "整页 A4、400 dpi（{} × {} 像素）：{:.0} ms，PNG（Base64）{} 字符",
        page["width"],
        page["height"],
        started.elapsed().as_secs_f64() * 1000.0,
        page["png"].as_str().unwrap().len()
    );
}

#[tokio::test]
async fn page_kinds_tell_scans_with_and_without_a_text_layer_from_regular_pages() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("page-kinds");
    let path = dir.join("扫描件.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": 200.0, "height": 300.0 }),
        )
        .await;
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = opened["docId"].as_u64().unwrap();
    async fn kinds(engine: &mut Engine, doc_id: u64) -> Value {
        engine
            .call(
                method::OCR_PAGE_KINDS,
                json!({ "docId": doc_id, "pageIds": [0] }),
            )
            .await["pages"]
            .clone()
    }
    assert_eq!(
        kinds(&mut engine, doc_id).await,
        json!([{ "pageId": 0, "kind": "regular" }])
    );

    // 没有分辨率信息的图片按 150 dpi：420×630 像素是 201.6×302.4 pt，盖满整页
    engine
        .edit(
            method::COMP_PLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "at": [0, 0],
                "name": "scan.png", "data": png_base64(420, 630, [230, 230, 225, 255]),
            }),
        )
        .await;
    assert_eq!(
        kinds(&mut engine, doc_id).await,
        json!([{ "pageId": 0, "kind": "scan" }])
    );

    engine
        .edit(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 1, "pageId": 0, "language": "english",
                "lines": [{ "text": "INVOICE", "quad": [[20, 20], [120, 20], [120, 40], [20, 40]] }],
            }),
        )
        .await;
    assert_eq!(
        kinds(&mut engine, doc_id).await,
        json!([{ "pageId": 0, "kind": "scanWithText" }])
    );

    let missing = engine
        .call_err(
            method::OCR_PAGE_KINDS,
            json!({ "docId": doc_id, "pageIds": [0, 1] }),
        )
        .await;
    assert_eq!(
        missing["code"],
        ErrorCode::InvalidArgument.code(),
        "{missing}"
    );
}

#[tokio::test]
async fn doc_open_failures_use_the_protocol_error_codes() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    let missing = engine
        .call_err(
            method::DOC_OPEN,
            json!({ "path": sample("no-such-file.pdf") }),
        )
        .await;
    assert_eq!(missing["code"], ErrorCode::FileNotFound.code(), "{missing}");

    let dir = TempDir::new("garbage-e2e");
    let garbage = dir.join("garbage.pdf");
    std::fs::write(&garbage, b"this is not a pdf").unwrap();
    let damaged = engine
        .call_err(
            method::DOC_OPEN,
            json!({ "path": garbage.to_string_lossy() }),
        )
        .await;
    assert_eq!(damaged["code"], ErrorCode::FileDamaged.code(), "{damaged}");

    assert_eq!(engine.recovery_docs(), 0, "打不开的文件不该记进恢复文件");
}

/// 引擎被强制结束后，新引擎按恢复文件把文档重新打开，并在 `session.hello` 里报告（方案 9.3）。
#[tokio::test]
async fn a_new_engine_reopens_documents_from_the_recovery_file() {
    let dir = TempDir::new("e2e-recovery");
    let recovery = dir.join("session.json");
    let mut first = Engine::start(Some(recovery.clone())).await;
    assert_eq!(first.hello().await["restored"], json!([]));
    first.open("freight-bl-composite.pdf").await;
    // 结束进程，但留下恢复文件。
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    first.recovery = PathBuf::new();
    drop(first);

    let mut second = Engine::start(Some(recovery)).await;
    let hello = second.hello().await;
    let restored = hello["restored"].as_array().expect("restored");
    assert_eq!(restored.len(), 1, "{hello}");
    assert_eq!(restored[0]["path"], sample("freight-bl-composite.pdf"));
    assert_eq!(restored[0]["pageCount"], 1);

    // 恢复出来的文档直接可用。
    let doc_id = restored[0]["docId"].as_u64().unwrap();
    let (_, ready) = second.render_tile(doc_id, 1.0, 0, 0).await;
    assert_eq!(ready["docId"], doc_id);
}

/// 自动备份（方案 9.3）：有没保存的修改的文档，空闲时过一个间隔就完整写一份备份，记进恢复文件；
/// 引擎崩溃后重启从备份打开（没保存的修改还在，路径仍是原文件，标成没保存），原文件一直没动；
/// 存好之后备份作废、文件删掉。
#[tokio::test]
async fn unsaved_changes_survive_an_engine_crash_through_the_automatic_backup() {
    let dir = TempDir::new("backup-e2e");
    let original = dir.join("提单.pdf");
    std::fs::copy(sample("freight-bl-composite.pdf"), &original).unwrap();
    let before = std::fs::read(&original).unwrap();
    let path = original.to_string_lossy().into_owned();
    let recovery = dir.join("session-e2e.json");

    let mut first = Engine::start_with(
        Some(recovery.clone()),
        &[("MAGPDF_RECOVERY_INTERVAL_MS", "200")],
    )
    .await;
    first.hello().await;
    let doc = first.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = doc["docId"].as_u64().unwrap();
    assert_eq!(doc["unsaved"], false);
    first
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "BACKUP-1" }, "at": [100, 700],
            }),
        )
        .await;
    first.event(event::DOC_CHANGED).await;
    // 等自动备份写好、记进恢复文件
    let started = Instant::now();
    let snapshot = loop {
        let state = first.recovery_state();
        if let Some(file) = state["docs"][0]["snapshot"].as_str()
            && std::path::Path::new(file).is_file()
        {
            break file.to_owned();
        }
        assert!(
            started.elapsed() < STEP_TIMEOUT,
            "自动备份没有写出来：{state}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(
        snapshot.starts_with(&*dir.to_string_lossy()),
        "备份放在恢复文件旁边：{snapshot}"
    );

    // 引擎崩溃：恢复文件和备份留下，原文件没动
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    first.recovery = PathBuf::new();
    drop(first);
    assert_eq!(std::fs::read(&original).unwrap(), before);

    let mut second = Engine::start(Some(recovery.clone())).await;
    let hello = second.hello().await;
    let restored = &hello["restored"][0];
    assert_eq!(
        (&restored["path"], &restored["unsaved"]),
        (&json!(path), &json!(true)),
        "{hello}"
    );
    let doc_id = restored["docId"].as_u64().unwrap();
    let objects = second.objects(doc_id).await;
    assert_eq!(
        objects.last().unwrap()["comp"]["params"]["content"],
        "BACKUP-1"
    );

    // 存好了：存回原文件，备份作废
    second
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    assert_ne!(std::fs::read(&original).unwrap(), before);
    assert!(second.recovery_state()["docs"][0].get("snapshot").is_none());
    assert!(
        !std::path::Path::new(&snapshot).exists(),
        "存好之后备份删掉了"
    );

    drop(second);
}

#[tokio::test]
async fn unknown_method_is_rejected_and_shutdown_exits_cleanly() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let error = engine.call_err("no.such.method", json!({})).await;
    assert_eq!(error["code"], ErrorCode::Protocol.code());

    let bad = engine
        .call_err(method::DOC_OPEN, json!({ "path": 42 }))
        .await;
    assert_eq!(bad["code"], ErrorCode::InvalidArgument.code());

    assert_eq!(engine.call(method::SESSION_SHUTDOWN, json!({})).await, true);
    let deadline = Instant::now() + STEP_TIMEOUT;
    let status = loop {
        if let Some(status) = engine.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "session.shutdown 之后引擎没有退出"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(status.success(), "{status}");
}

/// 主进程没了（崩溃或被结束，管道随之断开），引擎要自己退出。管道名里有主进程的 PID 和随机串，
/// 不会再有人连上来；留下来等只会变成没人管的进程，还占着文档。
#[tokio::test]
async fn the_engine_exits_when_the_host_goes_away() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    engine.open("freight-bl-composite.pdf").await;

    engine.hang_up();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = engine.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "管道断开 5 秒之后引擎还在运行");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(status.success(), "{status}");
}

/// 按序号批量生成（《接口协议》6.12）：`batch.check` 给出预览和问题；`batch.prepare` 再查一遍，通过了把文档
/// 现在的样子（没保存的修改也在内）写出来；任务进程（`--job`）从标准输入读任务，按行报进度，结果是新文件。
#[tokio::test]
async fn serial_batch_is_checked_prepared_and_generated_by_a_job_process() {
    use std::io::{BufRead, BufReader, Write};

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("batch");
    let blank = dir.join("标签.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": blank, "width": 283.0, "height": 425.0 }),
        )
        .await;
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": blank }))
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    for (version, (kind, params, at)) in [
        (
            "serial",
            json!({ "content": "C/NO. {n}/{N}", "extra": { "pad": 3, "total": 12 } }),
            [20, 400],
        ),
        ("code128", json!({ "content": "BOX{n}" }), [20, 300]),
        ("text", json!({ "content": "FIXED" }), [20, 200]),
    ]
    .into_iter()
    .enumerate()
    {
        engine
            .edit(
                method::COMP_PLACE,
                json!({
                    "docId": doc_id, "baseVersion": version, "pageId": 0, "type": kind,
                    "params": params, "at": at,
                }),
            )
            .await;
    }

    // 没给总数时按序号组件的参数
    let checked = engine
        .call(method::BATCH_CHECK, json!({ "docId": doc_id }))
        .await;
    assert_eq!(
        (&checked["total"], &checked["start"], &checked["step"]),
        (&json!(12), &json!(1), &json!(1))
    );
    assert_eq!(checked["columns"], json!(["序号", "Code 128"]));
    assert_eq!(
        checked["preview"][3],
        json!({ "n": 12, "values": ["C/NO. 012/12", "BOX012"] })
    );
    assert_eq!(checked["problemCount"], 0);

    let source = dir.join("source.pdf");
    let error = engine
        .call_err(
            method::BATCH_PREPARE,
            json!({ "docId": doc_id, "path": source, "total": 0, "start": 1, "step": 1 }),
        )
        .await;
    assert_eq!(error["code"], ErrorCode::InvalidArgument.code());
    assert!(!source.exists());
    let prepared = engine
        .call(
            method::BATCH_PREPARE,
            json!({ "docId": doc_id, "path": source, "total": 4, "start": 7, "step": 2 }),
        )
        .await;
    assert_eq!(prepared["pages"], 1);

    let output = dir.join("结果.pdf");
    let mut job = Command::new(env!("CARGO_BIN_EXE_magpdf-engine"))
        .arg("--job")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let spec = json!({
        "kind": "batchSerial", "source": source, "output": output,
        "total": 4, "start": 7, "step": 2,
    });
    writeln!(job.stdin.take().unwrap(), "{spec}").unwrap();
    let lines: Vec<Value> = BufReader::new(job.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    assert!(job.wait().unwrap().success());
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(lines[0], json!({ "progress": { "done": 1, "total": 4 } }));
    assert_eq!(lines[4], json!({ "done": { "pages": 4 } }));

    let result = engine
        .call(method::DOC_OPEN, json!({ "path": output }))
        .await;
    assert_eq!(result["pageCount"], 4);
    let result_id = result["docId"].as_u64().unwrap();
    let mut serials = Vec::new();
    for page in 0..4u64 {
        let listed = engine
            .call(
                method::OBJ_LIST,
                json!({ "docId": result_id, "pageId": page }),
            )
            .await;
        let comps: Vec<&Value> = listed
            .as_array()
            .unwrap()
            .iter()
            .filter(|object| object["comp"].is_object())
            .collect();
        assert_eq!(comps.len(), 2, "{listed}");
        serials.push(comps[0]["comp"]["params"]["extra"]["preview"].clone());
        assert_eq!(
            comps[1]["comp"]["params"]["content"],
            format!("BOX{:03}", 7 + 2 * page)
        );
    }
    assert_eq!(serials, [json!(7.0), json!(9.0), json!(11.0), json!(13.0)]);

    // 模板读不到：失败，说明写在最后一行
    let mut job = Command::new(env!("CARGO_BIN_EXE_magpdf-engine"))
        .arg("--job")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let missing = json!({
        "kind": "batchSerial", "source": dir.join("没有.pdf"), "output": dir.join("x.pdf"),
        "total": 1, "start": 1, "step": 1,
    });
    writeln!(job.stdin.take().unwrap(), "{missing}").unwrap();
    let mut last = String::new();
    BufReader::new(job.stdout.take().unwrap())
        .read_line(&mut last)
        .unwrap();
    assert!(!job.wait().unwrap().success());
    let last: Value = serde_json::from_str(&last).unwrap();
    assert!(
        last["failed"]["message"]
            .as_str()
            .unwrap()
            .starts_with("读不到模板"),
        "{last}"
    );
}

/// 内容已知的单页 PDF（可以带一个有外观流的批注），写到 `dir` 下，返回路径。打印预览的测试靠它知道每个像素该是什么色。
fn write_plain_pdf(
    dir: &std::path::Path,
    name: &str,
    media_box: &str,
    content: &str,
    annotation: Option<&str>,
) -> String {
    write_pages_pdf(dir, name, &[(media_box, content)], annotation)
}

/// 内容已知的多页 PDF：每页给 `(MediaBox, 内容流)`；`annotation` 是第一页上一个批注的外观流（批注盖在页面坐标
/// [300 700 400 750]，带“打印”标志）。
fn write_pages_pdf(
    dir: &std::path::Path,
    name: &str,
    pages: &[(&str, &str)],
    annotation: Option<&str>,
) -> String {
    let count = pages.len();
    let first_extra = 3 + 2 * count;
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {count} >>",
            (0..count)
                .map(|i| format!("{} 0 R", 3 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for (i, (media_box, content)) in pages.iter().enumerate() {
        let annots = if i == 0 && annotation.is_some() {
            format!(" /Annots [{first_extra} 0 R]")
        } else {
            String::new()
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox {media_box} /Contents {} 0 R /Resources << >>{annots} >>",
            4 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    if let Some(form) = annotation {
        objects.push(format!(
            "<< /Type /Annot /Subtype /Stamp /Rect [300 700 400 750] /F 4 /AP << /N {} 0 R >> >>",
            first_extra + 1
        ));
        objects.push(format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 100 50] /Length {} >>\nstream\n{form}\nendstream",
            form.len()
        ));
    }
    write_objects(dir, name, &objects)
}

/// 按先后编号（从 1 起，第一个是目录）的对象拼成一份 PDF 写到 `dir` 下，返回路径。
fn write_objects(dir: &std::path::Path, name: &str, objects: &[String]) -> String {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    let path = dir.join(name);
    std::fs::write(&path, out).unwrap();
    path.to_string_lossy().into_owned()
}

/// 一页 A4：页面内容是左边的红方块，右边是一个有外观流的黑色表单域，都在离页面上边 92–142 pt 处。
fn form_sample(dir: &std::path::Path) -> String {
    let content = "1 0 0 rg 100 700 100 50 re f";
    let appearance = "0 g 0 0 100 50 re f";
    write_objects(
        dir,
        "表单.pdf",
        &[
            "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] >> >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595.28 841.89] /Contents 4 0 R /Resources << >> /Annots [5 0 R] >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Annot /Subtype /Widget /FT /Btn /T (a) /Rect [300 700 400 750] /F 4 /V /Yes /AS /Yes /AP << /N << /Yes 6 0 R >> >> >>".to_owned(),
            format!("<< /Type /XObject /Subtype /Form /BBox [0 0 100 50] /Length {} >>\nstream\n{appearance}\nendstream", appearance.len()),
        ],
    )
}

/// A4 纸、有 5 mm 不可打印边、实际大小、彩色的预览参数；要改的项自己改。
fn preview_params(doc_id: u64) -> Value {
    json!({
        "docId": doc_id, "pageId": 0,
        "paper": [595.28, 841.89],
        "printable": [14.17, 14.17, 581.11, 827.72],
        "dpi": [600, 600],
        "scale": { "mode": "actual" },
        "color": "color",
        "annotations": "docAndAnnots",
        "offsetMm": [0, 0],
        "label": false,
        "width": 595,
    })
}

/// 打开一个文件，返回 docId。
async fn open_path(engine: &mut Engine, path: &str) -> u64 {
    let opened = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    opened["docId"].as_u64().unwrap()
}

/// 解开预览的 PNG。
fn preview_image(result: &Value) -> image::RgbaImage {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let png = STANDARD.decode(result["png"].as_str().unwrap()).unwrap();
    image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .unwrap()
        .to_rgba8()
}

/// 预览图上纸张坐标 `(x, y)`（pt）处的颜色，图宽对应 `paper_width`。
fn preview_rgb(image: &image::RgbaImage, paper_width: f64, x: f64, y: f64) -> [u8; 3] {
    let scale = f64::from(image.width()) / paper_width;
    let pixel = image.get_pixel((x * scale) as u32, (y * scale) as u32).0;
    [pixel[0], pixel[1], pixel[2]]
}

#[track_caller]
fn assert_rgb_near(actual: [u8; 3], expected: [u8; 3], what: &str) {
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, e)| a.abs_diff(e) <= 12),
        "{what}：应该是 {expected:?}，实际是 {actual:?}"
    );
}

fn assert_close(value: &Value, expected: f64, what: &str) {
    let value = value.as_f64().unwrap();
    assert!(
        (value - expected).abs() < 0.01,
        "{what}：应该是 {expected}，实际是 {value}"
    );
}

/// 打印里的表单域：`docAndAnnots` 页面和域都画，`docOnly` 不画域，`formsOnly` 只画域、没有条码可查；
/// 打开着的文档不动。
#[tokio::test]
async fn form_fields_are_previewed_and_checked_as_they_print() {
    const WHITE: [u8; 3] = [255, 255, 255];
    const RED: [u8; 3] = [255, 0, 0];
    const BLACK: [u8; 3] = [0, 0, 0];
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("forms-e2e");
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": form_sample(&dir) }))
        .await;
    assert_eq!(opened["formFields"], true, "{opened}");
    let doc_id = opened["docId"].as_u64().unwrap();
    place(
        &mut engine,
        doc_id,
        0,
        0,
        "code128",
        json!({ "content": "FORMS-1" }),
        [100.0, 560.0],
    )
    .await;
    for (annotations, content, field, codes) in [
        ("docAndAnnots", RED, BLACK, 1),
        ("docOnly", RED, WHITE, 1),
        ("formsOnly", WHITE, BLACK, 0),
    ] {
        let mut params = preview_params(doc_id);
        params["annotations"] = json!(annotations);
        let result = engine.call(method::PRINT_PREVIEW, params).await;
        let image = preview_image(&result);
        assert_eq!(
            preview_rgb(&image, 595.28, 150.0, 117.0),
            content,
            "{annotations} 内容"
        );
        assert_eq!(
            preview_rgb(&image, 595.28, 350.0, 117.0),
            field,
            "{annotations} 域"
        );
        let mut params = check_params(doc_id);
        params["annotations"] = json!(annotations);
        let checked = engine.call(method::PRINT_CHECK, params).await;
        assert_eq!(
            checked["barcodes"].as_array().unwrap().len(),
            codes,
            "{annotations}: {checked}"
        );
    }
    let snapshot = dir.join("快照.pdf");
    engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [0], "path": snapshot, "purpose": "print" }),
        )
        .await;

    // 真打印：只打表单域
    if let Some(_printing) = print_to_pdf().await {
        let mut settings = print_settings(PRINT_TO_PDF);
        settings["annotations"] = json!("formsOnly");
        let output = dir.join("表单域.pdf");
        let (lines, success) = finish_job(start_job(&json!({
            "kind": "print", "source": snapshot, "settings": settings, "output": output,
        })));
        assert!(success, "{lines:?}");
        assert_eq!(printed_pages(lines.last().unwrap()), 1);
        let printed = wait_for_printed_pdf(&mut engine, &output, 1).await;
        let picture = picture_of_page(&mut engine, printed, 0).await;
        let paper = [595.32, 841.92];
        assert_eq!(colored_pixels(&picture), 0, "红方块不打");
        assert_eq!(
            dark_pixels_in(&picture, paper, [95.0, 555.0, 250.0, 600.0]),
            0,
            "条码不打"
        );
        assert!(dark_pixels_in(&picture, paper, [300.0, 700.0, 400.0, 750.0]) > 3000);
    }
    drop(engine);
}

/// 打印预览（`print.preview`）：页面按排版落在纸上，排版的结果原样带回；转 90°、适合纸张、偏移、灰度都对；
/// 不动文档。
#[tokio::test]
async fn print_preview_draws_the_page_where_the_layout_puts_it() {
    const WHITE: [u8; 3] = [255, 255, 255];
    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    let dir = TempDir::new("preview-e2e");
    // 竖的 A4：红块在显示坐标 (100..200, 92..142)
    let portrait = write_plain_pdf(
        &dir,
        "portrait.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 100 700 100 50 re f",
        None,
    );
    // 横的 A4：蓝块在显示坐标 (100..200, 145..195)；逆时针转 90° 之后在纸上 (145..195, 642..742)
    let landscape = write_plain_pdf(
        &dir,
        "landscape.pdf",
        "[0 0 841.89 595.28]",
        "0 0 1 rg 100 400 100 50 re f",
        None,
    );
    // A5：整页涂绿，适合纸张时放大到可打印区域里
    let a5 = write_plain_pdf(
        &dir,
        "a5.pdf",
        "[0 0 419.53 595.28]",
        "0 1 0 rg 0 0 419.53 595.28 re f",
        None,
    );

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let portrait_id = open_path(&mut engine, &portrait).await;
    let landscape_id = open_path(&mut engine, &landscape).await;
    let a5_id = open_path(&mut engine, &a5).await;

    // 实际大小：红块原样在纸上，页面的矩形整个盖着纸，页边是白的所以没有内容被裁掉
    let result = engine
        .call(method::PRINT_PREVIEW, preview_params(portrait_id))
        .await;
    let image = preview_image(&result);
    // 高按纸张的比例：595 × 841.89 / 595.28 = 841.5，取整是 841
    assert_eq!((image.width(), image.height()), (595, 841));
    assert_rgb_near(preview_rgb(&image, 595.28, 150.0, 117.0), RED, "红块");
    assert_rgb_near(preview_rgb(&image, 595.28, 50.0, 117.0), WHITE, "红块左边");
    assert_rgb_near(preview_rgb(&image, 595.28, 150.0, 300.0), WHITE, "红块下边");
    // f32 经过 JSON 变成 f64，尾巴上有误差，比的时候留一点余地
    for (field, expected) in [
        ("paper", vec![595.28, 841.89]),
        ("printable", vec![14.17, 14.17, 581.11, 827.72]),
        ("placement", vec![0.0, 0.0, 595.28, 841.89]),
    ] {
        let values = result[field].as_array().unwrap();
        assert_eq!(values.len(), expected.len(), "{field}");
        for (value, expected) in values.iter().zip(expected) {
            assert_close(value, expected, field);
        }
    }
    assert_eq!(result["rotated"], false);
    assert_close(&result["scale"], 1.0, "scale");
    assert_eq!(result["clipped"], false, "{result}");
    assert_eq!(result["sizeMismatch"], false);
    // fit_scale = min(566.94 / 595.28, 813.55 / 841.89)
    assert_close(&result["fitScale"], 566.94 / 595.28, "fitScale");

    // 横的页打到竖的纸上：逆时针转 90°
    let result = engine
        .call(method::PRINT_PREVIEW, preview_params(landscape_id))
        .await;
    assert_eq!(result["rotated"], true);
    let image = preview_image(&result);
    assert_rgb_near(
        preview_rgb(&image, 595.28, 170.0, 692.0),
        BLUE,
        "转过的蓝块",
    );
    assert_rgb_near(
        preview_rgb(&image, 595.28, 425.0, 150.0),
        WHITE,
        "顺时针转的话蓝块会在这里",
    );
    assert_eq!(result["sizeMismatch"], false, "转过之后和纸张一样大");

    // 适合纸张：A5 放大到正好放进可打印区域，居中在可打印区域里
    let mut params = preview_params(a5_id);
    params["scale"] = json!({ "mode": "fit" });
    let result = engine.call(method::PRINT_PREVIEW, params).await;
    let scale = 566.94 / 419.53;
    assert_close(&result["scale"], scale, "适合纸张的倍数");
    let placement = &result["placement"];
    assert_close(&placement[0], 14.17, "适合纸张：左");
    assert_close(&placement[2], 581.11, "适合纸张：右");
    let center_y = (14.17 + 827.72) / 2.0;
    assert_close(
        &placement[1],
        center_y - 595.28 * scale / 2.0,
        "适合纸张：上",
    );
    assert_eq!(result["clipped"], false);
    assert_eq!(result["sizeMismatch"], true, "A5 和 A4 不一样大");
    let image = preview_image(&result);
    assert_rgb_near(
        preview_rgb(&image, 595.28, 300.0, 420.0),
        [0, 255, 0],
        "绿页",
    );
    assert_rgb_near(
        preview_rgb(&image, 595.28, 8.0, 420.0),
        WHITE,
        "可打印区域外的纸",
    );

    // 偏移 10 mm：整页右移 28.35 pt
    let mut params = preview_params(portrait_id);
    params["offsetMm"] = json!([10, 0]);
    let result = engine.call(method::PRINT_PREVIEW, params).await;
    assert_close(
        &result["placement"][0],
        10.0 * 72.0 / 25.4,
        "偏移之后的左边",
    );
    let image = preview_image(&result);
    assert_rgb_near(
        preview_rgb(&image, 595.28, 178.0, 117.0),
        RED,
        "挪过去的红块",
    );
    assert_rgb_near(
        preview_rgb(&image, 595.28, 110.0, 117.0),
        WHITE,
        "红块原来的位置",
    );

    // 灰度：三个通道相等，红色是中灰
    let mut params = preview_params(portrait_id);
    params["color"] = json!("gray");
    let result = engine.call(method::PRINT_PREVIEW, params).await;
    let image = preview_image(&result);
    let [r, g, b] = preview_rgb(&image, 595.28, 150.0, 117.0);
    assert!(r == g && g == b && r < 150, "灰度：{r} {g} {b}");

    // 预览不是修改：版本号不变，也没有 doc.changed
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": portrait_id }))
        .await;
    assert_eq!(snapshot["version"], 0);
}

/// `clipped` 看内容：页边是空白时不算，内容贴着页边伸进不可打印的边里、或者放大后伸出纸张才算。
#[tokio::test]
async fn print_preview_reports_clipped_only_when_content_is_cut_off() {
    let dir = TempDir::new("clipped-e2e");
    let margins = write_plain_pdf(
        &dir,
        "margins.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 100 700 100 50 re f",
        None,
    );
    let edge = write_plain_pdf(
        &dir,
        "edge.pdf",
        "[0 0 595.28 841.89]",
        "0 0 0 rg 0 0 595.28 30 re f",
        None,
    );
    let corner = write_plain_pdf(
        &dir,
        "corner.pdf",
        "[0 0 595.28 841.89]",
        "0 0 0 rg 10 10 50 50 re f",
        None,
    );
    // 内容在页面中央：放大之后页面比纸大，内容还在纸上
    let center = write_plain_pdf(
        &dir,
        "center.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 250 400 100 50 re f",
        None,
    );
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let mut ids = Vec::new();
    for path in [margins, edge, corner, center] {
        ids.push(open_path(&mut engine, &path).await);
    }

    let result = engine
        .call(method::PRINT_PREVIEW, preview_params(ids[0]))
        .await;
    assert_eq!(
        result["clipped"], false,
        "A4 打到有不可打印边的 A4 纸上，页边是空白"
    );
    let result = engine
        .call(method::PRINT_PREVIEW, preview_params(ids[1]))
        .await;
    assert_eq!(result["clipped"], true, "内容贴着页边，伸进不可打印的边里");
    // 放大到 150% 之后页面比纸大，左下角的内容在纸张之外（预览图上没有画，也要算）
    let mut params = preview_params(ids[2]);
    params["scale"] = json!({ "mode": "custom", "percent": 150 });
    let result = engine.call(method::PRINT_PREVIEW, params).await;
    assert_eq!(result["clipped"], true);
    let mut params = preview_params(ids[3]);
    params["scale"] = json!({ "mode": "custom", "percent": 150 });
    let result = engine.call(method::PRINT_PREVIEW, params).await;
    assert_eq!(result["clipped"], false, "页面伸出了纸张，伸出去的是空白");
}

/// 批注按设置画：“文档和批注”画出来，“仅文档”不画；标签模式不做边缘平滑，别的模式平滑。
#[tokio::test]
async fn print_preview_follows_the_annotation_and_label_settings() {
    let dir = TempDir::new("preview-style-e2e");
    let annotated = write_plain_pdf(
        &dir,
        "annotated.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 100 700 100 50 re f",
        Some("0 1 0 rg 0 0 100 50 re f"),
    );
    // 600 × 800 的纸、72 dpi：标签模式的点阵正好是 600 × 800，宽 600 的预览不用缩放；
    // 斜边要平滑才有中间色（矩形的边 PDFium 总是贴着像素，看不出来）
    let edges = write_plain_pdf(
        &dir,
        "edges.pdf",
        "[0 0 600 800]",
        "1 0 0 rg 100.4 400.4 m 200.6 400.4 l 150.5 500.4 l f",
        None,
    );
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let annotated_id = open_path(&mut engine, &annotated).await;
    let edges_id = open_path(&mut engine, &edges).await;

    // 批注在页面坐标 (300..400, 700..750)，显示坐标 (300..400, 91.9..141.9)
    let with = engine
        .call(method::PRINT_PREVIEW, preview_params(annotated_id))
        .await;
    let image = preview_image(&with);
    assert_rgb_near(
        preview_rgb(&image, 595.28, 350.0, 117.0),
        [0, 255, 0],
        "批注",
    );
    let mut params = preview_params(annotated_id);
    params["annotations"] = json!("docOnly");
    let without = engine.call(method::PRINT_PREVIEW, params).await;
    let image = preview_image(&without);
    assert_rgb_near(
        preview_rgb(&image, 595.28, 350.0, 117.0),
        [255, 255, 255],
        "仅文档不画批注",
    );
    assert_rgb_near(
        preview_rgb(&image, 595.28, 150.0, 117.0),
        [255, 0, 0],
        "文档的内容照常画",
    );

    // 红三角形中间一行像素里有几种颜色：标签模式只有白和红，平滑的话斜边上有中间色
    let colors_in_row = |image: &image::RgbaImage| {
        let y = 800 - 450;
        let mut seen: Vec<[u8; 3]> = Vec::new();
        for x in 90..215 {
            let pixel = image.get_pixel(x, y).0;
            let rgb = [pixel[0], pixel[1], pixel[2]];
            if !seen.contains(&rgb) {
                seen.push(rgb);
            }
        }
        seen
    };
    let mut params = preview_params(edges_id);
    params["paper"] = json!([600, 800]);
    params["printable"] = json!([0, 0, 600, 800]);
    params["dpi"] = json!([72, 72]);
    params["width"] = json!(600);
    let smooth = engine.call(method::PRINT_PREVIEW, params.clone()).await;
    let smooth = preview_image(&smooth);
    assert_eq!((smooth.width(), smooth.height()), (600, 800));
    params["label"] = json!(true);
    let sharp = engine.call(method::PRINT_PREVIEW, params).await;
    let sharp = preview_image(&sharp);
    assert_eq!(
        colors_in_row(&sharp),
        vec![[255, 255, 255], [255, 0, 0]],
        "标签模式不做边缘平滑：只有白和红"
    );
    assert!(
        colors_in_row(&smooth).len() > 2,
        "不是标签模式时边缘是平滑的"
    );
}

/// 预览的参数不对、页不存在：报已有的 3005，不动文档；宽度最多 2000。
#[tokio::test]
async fn print_preview_refuses_bad_arguments_and_caps_the_width() {
    let dir = TempDir::new("preview-bad-e2e");
    let path = write_plain_pdf(
        &dir,
        "plain.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 100 700 100 50 re f",
        None,
    );
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = open_path(&mut engine, &path).await;

    let mut cases: Vec<(&str, Value)> = Vec::new();
    for (what, field, value) in [
        ("没有的页", "pageId", json!(99)),
        ("没有的文档", "docId", json!(4242)),
        ("宽度是 0", "width", json!(0)),
        ("纸张宽度是 0", "paper", json!([0, 841.89])),
        ("纸张大得离谱", "paper", json!([595.28, 90000])),
        ("可打印区域是空的", "printable", json!([100, 100, 100, 200])),
        (
            "自定义比例是 0",
            "scale",
            json!({ "mode": "custom", "percent": 0 }),
        ),
    ] {
        let mut params = preview_params(doc_id);
        params[field] = value;
        cases.push((what, params));
    }
    for (what, params) in cases {
        let refused = engine.call_err(method::PRINT_PREVIEW, params).await;
        assert_eq!(refused["code"], ErrorCode::InvalidArgument.code(), "{what}");
    }

    let mut params = preview_params(doc_id);
    params["width"] = json!(5000);
    let result = engine.call(method::PRINT_PREVIEW, params).await;
    let image = preview_image(&result);
    assert_eq!(image.width(), 2000, "宽度最多 2000");
    assert_eq!(
        image.height(),
        (2000.0_f64 * 841.89 / 595.28).round() as u32
    );
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0);
}

// ---- 打印前的条码检查（`print.check`）----

/// 条码检查的参数：没有打印设置（`sheet` 是 null）时纸张就是页面本身，按 203 dpi 的标签打印机算。
fn check_params(doc_id: u64) -> Value {
    json!({
        "docId": doc_id, "pageId": 0,
        "sheet": null,
        "dpi": [203, 203],
        "annotations": "docAndAnnots",
        "label": true,
    })
}

/// 有打印设置的：纸张 `paper`，可打印区域 `printable`（左、上、右、下），实际大小，没有偏移。
fn check_params_on(doc_id: u64, paper: [f64; 2], printable: [f64; 4]) -> Value {
    let mut params = check_params(doc_id);
    params["sheet"] = json!({
        "paper": paper, "printable": printable,
        "scale": { "mode": "actual" }, "offsetMm": [0, 0],
    });
    params
}

/// 新建一页 `size`（宽、高，pt）的空白页，按 `(类型, 参数, 左上角)` 放上组件，返回 docId。
async fn blank_with_components(
    engine: &mut Engine,
    dir: &std::path::Path,
    name: &str,
    size: [f64; 2],
    components: &[(&str, Value, [f64; 2])],
) -> u64 {
    let path = dir.join(name);
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": size[0], "height": size[1] }),
        )
        .await;
    let doc_id = open_path(engine, &path.to_string_lossy()).await;
    for (version, (kind, params, at)) in components.iter().enumerate() {
        engine
            .edit(
                method::COMP_PLACE,
                json!({
                    "docId": doc_id, "baseVersion": version, "pageId": 0, "type": kind,
                    "params": params, "at": at,
                }),
            )
            .await;
    }
    doc_id
}

/// 条码组件的白色底比符号多出来的静区（四边各多少 pt）：QR 四边各 4 个模块，Data Matrix 各 1 个，Code 128 没有；
/// QR 和 Data Matrix 的模块都是 0.5 mm。
fn quiet_zone(kind: &str) -> f64 {
    let module = 0.5 / MM_PER_PT;
    match kind {
        "qr" => 4.0 * module,
        "datamatrix" => module,
        _ => 0.0,
    }
}

/// 页面上第 `index` 个组件里符号（条、模块）的外接矩形，去掉了白色的静区（页面坐标：左、下、右、上，y 向上）：
/// 检查量出来的是符号本身。
async fn component_bbox(engine: &mut Engine, doc_id: u64, index: usize) -> [f64; 4] {
    let objects = engine.objects(doc_id).await;
    let components: Vec<&Value> = objects.iter().filter(|o| o.get("comp").is_some()).collect();
    let component = components[index];
    let quiet = quiet_zone(component["comp"]["type"].as_str().unwrap());
    let [left, bottom, right, top] = bbox(component);
    [left + quiet, bottom + quiet, right - quiet, top - quiet]
}

/// 页面坐标的矩形换成纸上的矩形：纸和页面一样大、不转（左、上、右、下，y 向下）。
fn upright([left, bottom, right, top]: [f64; 4], page_height: f64) -> [f64; 4] {
    [left, page_height - top, right, page_height - bottom]
}

#[track_caller]
fn assert_rect_near(actual: &Value, expected: [f64; 4], tolerance: f64, what: &str) {
    let rect: Vec<f64> = actual
        .as_array()
        .unwrap_or_else(|| panic!("{what}：rect 不是数组：{actual}"))
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    assert_eq!(rect.len(), 4, "{what}：{actual}");
    for (i, name) in ["左", "上", "右", "下"].into_iter().enumerate() {
        assert!(
            (rect[i] - expected[i]).abs() <= tolerance,
            "{what}：{name}边应该是 {:.2}，实际是 {:.2}（整个矩形 {rect:?}，应该是 {expected:?}）",
            expected[i],
            rect[i]
        );
    }
}

/// 结果里找内容是 `text` 的那个条码。
#[track_caller]
fn barcode_with<'a>(result: &'a Value, text: &str) -> &'a Value {
    result["barcodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["text"] == text)
        .unwrap_or_else(|| panic!("结果里没有 {text}：{result}"))
}

/// 一个条码的 `problems` 里有没有这一种。
fn has_problem(barcode: &Value, kind: &str) -> bool {
    barcode["problems"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["kind"] == kind)
}

/// 4 × 6 英寸的标签上放 Code 128、QR、Data Matrix 各一个：页面坐标里的位置（左上角）。
fn label_components() -> Vec<(&'static str, Value, [f64; 2])> {
    vec![
        (
            "code128",
            json!({ "content": "BOX-0001", "size": 36.0 }),
            [20.0, 400.0],
        ),
        ("qr", json!({ "content": "MAG-QR-0001" }), [20.0, 300.0]),
        (
            "datamatrix",
            json!({ "content": "MAG-DM-0001" }),
            [150.0, 300.0],
        ),
    ]
}

/// 1 pt 是多少 mm。
const MM_PER_PT: f64 = 25.4 / 72.0;

/// 页面上的条码找得到，内容、位置、模块宽度都对，没有问题；结果从上到下、从左到右；不动文档。
#[tokio::test]
async fn print_check_finds_each_barcode_with_its_text_position_and_module_width() {
    let dir = TempDir::new("check-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = blank_with_components(
        &mut engine,
        &dir,
        "labels.pdf",
        [288.0, 432.0],
        &label_components(),
    )
    .await;

    let result = engine.call(method::PRINT_CHECK, check_params(doc_id)).await;
    let barcodes = result["barcodes"].as_array().unwrap();
    assert_eq!(barcodes.len(), 3, "{result}");
    // 没有打印设置：纸张就是页面，页面落在整张纸上
    assert_rect_near(
        &result["placement"],
        [0.0, 0.0, 288.0, 432.0],
        0.01,
        "placement",
    );
    assert_eq!(result["paper"], json!([288.0, 432.0]), "paper");
    // 从上到下、从左到右：Code 128 在上面一行，QR 和 Data Matrix 在下面一行
    let order: Vec<&str> = barcodes
        .iter()
        .map(|b| b["text"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["BOX-0001", "MAG-QR-0001", "MAG-DM-0001"]);

    // 引擎自己放的组件，位置是知道的；模块宽度：Code 128 是 1 pt，QR 和 Data Matrix 是 0.5 mm
    for (index, (text, symbology, module_mm)) in [
        ("BOX-0001", "code128", MM_PER_PT),
        ("MAG-QR-0001", "qrCode", 0.5),
        ("MAG-DM-0001", "dataMatrix", 0.5),
    ]
    .into_iter()
    .enumerate()
    {
        let barcode = barcode_with(&result, text);
        assert_eq!(barcode["symbology"], symbology, "{text}");
        assert_eq!(barcode["problems"], json!([]), "{text}：{barcode}");
        let bbox = component_bbox(&mut engine, doc_id, index).await;
        assert_rect_near(&barcode["rect"], upright(bbox, 432.0), 1.0, text);
        let measured = barcode["moduleMm"]
            .as_f64()
            .unwrap_or_else(|| panic!("{text}：没有量出模块宽度：{barcode}"));
        assert!(
            (measured - module_mm).abs() <= 0.01,
            "{text}：模块宽度应该是 {module_mm:.4} mm，量出 {measured:.4} mm"
        );
    }

    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 3, "只读，版本号不变（放了三个组件）");
}

/// 缩得很小：模块宽度低于建议值是 `smallModule`（量出的宽度是缩放之后的），再小打印出来读不出来是 `unreadable`。
#[tokio::test]
async fn print_check_flags_small_modules_and_codes_that_no_longer_read() {
    let dir = TempDir::new("check-small-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = blank_with_components(
        &mut engine,
        &dir,
        "labels.pdf",
        [288.0, 432.0],
        &label_components(),
    )
    .await;
    let scaled = |percent: f64, dpi: u32| {
        let mut params = check_params_on(doc_id, [288.0, 432.0], [0.0, 0.0, 288.0, 432.0]);
        params["sheet"]["scale"] = json!({ "mode": "custom", "percent": percent });
        params["dpi"] = json!([dpi, dpi]);
        params
    };

    // 缩到 30%、203 dpi：三个的模块都小于 0.25 mm，量出来的是缩放之后的宽度
    let result = engine.call(method::PRINT_CHECK, scaled(30.0, 203)).await;
    assert_eq!(result["barcodes"].as_array().unwrap().len(), 3, "{result}");
    for (text, module_mm) in [
        ("BOX-0001", MM_PER_PT * 0.3),
        ("MAG-QR-0001", 0.5 * 0.3),
        ("MAG-DM-0001", 0.5 * 0.3),
    ] {
        let barcode = barcode_with(&result, text);
        let small = barcode["problems"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["kind"] == "smallModule")
            .unwrap_or_else(|| panic!("{text} 应该有 smallModule：{barcode}"));
        assert_eq!(small["recommendedMm"].as_f64().unwrap(), 0.25, "{text}");
        let measured = small["moduleMm"].as_f64().unwrap();
        assert!(
            (measured - module_mm).abs() <= 0.01,
            "{text}：缩放之后的模块宽度应该是 {module_mm:.4} mm，量出 {measured:.4} mm"
        );
        assert_eq!(barcode["moduleMm"].as_f64().unwrap(), measured, "{text}");
    }

    // 600 dpi 的打印机缩到 40%：QR 的模块 0.2 mm 小于建议值，但有 4 个多点宽，打得出来也读得出来
    let result = engine.call(method::PRINT_CHECK, scaled(40.0, 600)).await;
    let qr = barcode_with(&result, "MAG-QR-0001");
    assert!(has_problem(qr, "smallModule"), "{qr}");
    assert!(!has_problem(qr, "unreadable"), "600 dpi 的点够细：{qr}");

    // 缩到 5%：模块不到一个点，打印出来读不出来；页面本身还是读得出来的，所以三个都找得到
    let result = engine.call(method::PRINT_CHECK, scaled(5.0, 600)).await;
    assert_eq!(result["barcodes"].as_array().unwrap().len(), 3, "{result}");
    for text in ["BOX-0001", "MAG-QR-0001", "MAG-DM-0001"] {
        let barcode = barcode_with(&result, text);
        assert!(has_problem(barcode, "unreadable"), "{text}：{barcode}");
        assert!(has_problem(barcode, "smallModule"), "{text}：{barcode}");
        assert!(!has_problem(barcode, "cut"), "{text}：{barcode}");
    }

    // 不是标签模式、300 dpi：打印网格比原页面粗，打印这一遍也要画（网格取打印机的分辨率，做边缘平滑）。
    // 实际大小读得出来，缩到 5% 读不出来
    let not_label = |percent: f64| {
        let mut params = scaled(percent, 300);
        params["label"] = json!(false);
        params
    };
    let result = engine.call(method::PRINT_CHECK, not_label(100.0)).await;
    assert_eq!(result["barcodes"].as_array().unwrap().len(), 3, "{result}");
    for barcode in result["barcodes"].as_array().unwrap() {
        assert_eq!(barcode["problems"], json!([]), "{barcode}");
    }
    let result = engine.call(method::PRINT_CHECK, not_label(5.0)).await;
    for text in ["BOX-0001", "MAG-QR-0001", "MAG-DM-0001"] {
        let barcode = barcode_with(&result, text);
        assert!(has_problem(barcode, "unreadable"), "{text}：{barcode}");
    }
}

/// 偏移把条码推到纸外面或者可打印区域外面一半：`cut`；`cut` 的条码打印这一遍读不出来也不再算 `unreadable`。
#[tokio::test]
async fn print_check_flags_a_barcode_pushed_half_outside_the_printable_area() {
    let dir = TempDir::new("check-cut-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = blank_with_components(
        &mut engine,
        &dir,
        "one.pdf",
        [288.0, 432.0],
        &[("qr", json!({ "content": "MAG-QR-0001" }), [20.0, 300.0])],
    )
    .await;
    let bbox = component_bbox(&mut engine, doc_id, 0).await;
    let [left, _, right, _] = bbox;
    let width = right - left;

    // 没有偏移：整个在可打印区域里
    let params = check_params_on(doc_id, [288.0, 432.0], [0.0, 0.0, 288.0, 432.0]);
    let result = engine.call(method::PRINT_CHECK, params.clone()).await;
    assert_eq!(barcode_with(&result, "MAG-QR-0001")["problems"], json!([]));

    // 往左推到一半在纸外面
    let mut pushed = params;
    pushed["sheet"]["offsetMm"] = json!([-(left + width / 2.0) * MM_PER_PT, 0]);
    let result = engine.call(method::PRINT_CHECK, pushed).await;
    let barcode = barcode_with(&result, "MAG-QR-0001");
    assert_eq!(barcode["problems"], json!([{ "kind": "cut" }]), "{barcode}");
    let rect = &barcode["rect"];
    assert!(
        rect[0].as_f64().unwrap() < -5.0 && rect[2].as_f64().unwrap() > 5.0,
        "一半在纸外面：{rect}"
    );

    // 可打印区域比纸小 10 pt：符号的左边在 25.7 pt，往左推 7 mm（19.8 pt）到 5.8 pt，压到了不可打印的边上，
    // 但还在纸上
    let mut params = check_params_on(doc_id, [288.0, 432.0], [10.0, 10.0, 278.0, 422.0]);
    params["sheet"]["offsetMm"] = json!([-7.0, 0]);
    let result = engine.call(method::PRINT_CHECK, params).await;
    let barcode = barcode_with(&result, "MAG-QR-0001");
    assert_eq!(barcode["problems"], json!([{ "kind": "cut" }]), "{barcode}");
    assert!(
        barcode["rect"][0].as_f64().unwrap() > 0.0,
        "还在纸上：{barcode}"
    );
    // 不推的话在可打印区域里
    let params = check_params_on(doc_id, [288.0, 432.0], [10.0, 10.0, 278.0, 422.0]);
    let result = engine.call(method::PRINT_CHECK, params).await;
    assert_eq!(barcode_with(&result, "MAG-QR-0001")["problems"], json!([]));
}

/// 页面带 `/Rotate`、页面和纸张一横一竖（排版转 90°）时，`rect` 还是条码在纸上的位置。
#[tokio::test]
async fn print_check_rects_follow_the_page_rotation_and_the_layout_turn() {
    let dir = TempDir::new("check-rot-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let components = label_components();

    // 竖的页转 90°（`/Rotate 90`）显示成横的，打到竖的纸上：排版再逆时针转 90°，两次抵消，位置和没转一样
    let rotated = blank_with_components(
        &mut engine,
        &dir,
        "rotated.pdf",
        [288.0, 432.0],
        &components,
    )
    .await;
    let boxes = [
        component_bbox(&mut engine, rotated, 0).await,
        component_bbox(&mut engine, rotated, 1).await,
        component_bbox(&mut engine, rotated, 2).await,
    ];
    engine
        .edit(
            method::PAGE_ROTATE,
            json!({ "docId": rotated, "baseVersion": 3, "pageIds": [0], "angle": 90 }),
        )
        .await;
    let result = engine
        .call(
            method::PRINT_CHECK,
            check_params_on(rotated, [288.0, 432.0], [0.0, 0.0, 288.0, 432.0]),
        )
        .await;
    assert_eq!(result["barcodes"].as_array().unwrap().len(), 3, "{result}");
    for (text, bbox) in ["BOX-0001", "MAG-QR-0001", "MAG-DM-0001"]
        .into_iter()
        .zip(boxes)
    {
        assert_rect_near(
            &barcode_with(&result, text)["rect"],
            upright(bbox, 432.0),
            1.0,
            &format!("/Rotate 90 再转回来：{text}"),
        );
    }

    // 同一页打到横的纸上：不用转，页面显示的位置（页面坐标 (x, y) 显示在 (y, x)）
    let result = engine
        .call(
            method::PRINT_CHECK,
            check_params_on(rotated, [432.0, 288.0], [0.0, 0.0, 432.0, 288.0]),
        )
        .await;
    for (text, [left, bottom, right, top]) in ["BOX-0001", "MAG-QR-0001", "MAG-DM-0001"]
        .into_iter()
        .zip(boxes)
    {
        assert_rect_near(
            &barcode_with(&result, text)["rect"],
            [bottom, left, top, right],
            1.0,
            &format!("/Rotate 90：{text}"),
        );
    }

    // 横的页（没有 /Rotate）打到竖的纸上：逆时针转 90°，页面显示的 (u, v) 到纸上的 (v, 宽 - u)
    let landscape = blank_with_components(
        &mut engine,
        &dir,
        "landscape.pdf",
        [432.0, 288.0],
        &[
            (
                "code128",
                json!({ "content": "BOX-0001", "size": 36.0 }),
                [20.0, 250.0],
            ),
            ("qr", json!({ "content": "MAG-QR-0001" }), [200.0, 200.0]),
        ],
    )
    .await;
    let result = engine
        .call(
            method::PRINT_CHECK,
            check_params_on(landscape, [288.0, 432.0], [0.0, 0.0, 288.0, 432.0]),
        )
        .await;
    assert_eq!(result["barcodes"].as_array().unwrap().len(), 2, "{result}");
    for (index, text) in ["BOX-0001", "MAG-QR-0001"].into_iter().enumerate() {
        let [left, bottom, right, top] = component_bbox(&mut engine, landscape, index).await;
        // 页面显示：(x, 288 - y)；逆时针转 90° 之后：(288 - y, 432 - x)
        let expected = [288.0 - top, 432.0 - right, 288.0 - bottom, 432.0 - left];
        let barcode = barcode_with(&result, text);
        assert_rect_near(
            &barcode["rect"],
            expected,
            1.0,
            &format!("横页打在竖纸上：{text}"),
        );
        assert_eq!(barcode["problems"], json!([]), "{text}：{barcode}");
    }
    assert_rect_near(
        &result["placement"],
        [0.0, 0.0, 288.0, 432.0],
        0.01,
        "placement",
    );
}

/// 没有条码的页（空白页、只有文字和图形的页）：`barcodes` 是空的。
#[tokio::test]
async fn print_check_finds_nothing_on_a_page_without_barcodes() {
    let dir = TempDir::new("check-none-e2e");
    let plain = write_plain_pdf(
        &dir,
        "plain.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 100 700 100 50 re f 0 0 0 rg 50 50 400 3 re f",
        None,
    );
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let blank = blank_with_components(&mut engine, &dir, "blank.pdf", [288.0, 432.0], &[]).await;
    let plain = open_path(&mut engine, &plain).await;
    for doc_id in [blank, plain] {
        let result = engine.call(method::PRINT_CHECK, check_params(doc_id)).await;
        assert_eq!(result["barcodes"], json!([]), "{result}");
    }
}

/// 参数不对、页不存在：报已有的 3005，不动文档。
#[tokio::test]
async fn print_check_refuses_bad_arguments() {
    let dir = TempDir::new("check-bad-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = blank_with_components(
        &mut engine,
        &dir,
        "labels.pdf",
        [288.0, 432.0],
        &label_components(),
    )
    .await;

    let on_paper = |field: &str, value: Value| {
        let mut params = check_params_on(doc_id, [288.0, 432.0], [0.0, 0.0, 288.0, 432.0]);
        match field {
            "paper" | "printable" | "scale" | "offsetMm" => params["sheet"][field] = value,
            _ => params[field] = value,
        }
        params
    };
    let cases = [
        ("没有的页", on_paper("pageId", json!(99))),
        ("没有的文档", on_paper("docId", json!(4242))),
        ("横向分辨率太低", on_paper("dpi", json!([49, 203]))),
        ("纵向分辨率太低", on_paper("dpi", json!([203, 49]))),
        ("横向分辨率太高", on_paper("dpi", json!([2401, 203]))),
        ("纵向分辨率太高", on_paper("dpi", json!([203, 2401]))),
        ("分辨率是 0", on_paper("dpi", json!([0, 0]))),
        ("没有打印设置时分辨率也要查", {
            let mut params = check_params(doc_id);
            params["dpi"] = json!([203, 0]);
            params
        }),
        ("纸张宽度是 0", on_paper("paper", json!([0, 432]))),
        ("纸张大得离谱", on_paper("paper", json!([288, 90000]))),
        (
            "可打印区域是空的",
            on_paper("printable", json!([100, 100, 100, 200])),
        ),
        (
            "自定义比例是 0",
            on_paper("scale", json!({ "mode": "custom", "percent": 0 })),
        ),
    ];
    for (what, params) in cases {
        let refused = engine.call_err(method::PRINT_CHECK, params).await;
        assert_eq!(refused["code"], ErrorCode::InvalidArgument.code(), "{what}");
    }
    // 分辨率正好在边界上是可以的（不是标签模式：2400 dpi 按 600 dpi 的网格画，不用再画打印这一遍）
    for dpi in [50, 2400] {
        let mut params = on_paper("dpi", json!([dpi, dpi]));
        params["label"] = json!(false);
        let result = engine.call(method::PRINT_CHECK, params).await;
        assert!(result["barcodes"].is_array(), "{dpi} dpi：{result}");
    }
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 3);
}

/// 按网格把 `doc_id` 的第 1 页拆开（`page.extract` 取出这一页、交给任务进程拆，和界面的“按网格拆分”一样）：
/// `grid` 是 `[列数, 行数]`，每格缩放到 `label`（宽、高，pt）的标签上，左页边距 `left` pt。返回拆出来的文档（已打开）。
async fn split_into_labels(
    engine: &mut Engine,
    dir: &std::path::Path,
    doc_id: u64,
    name: &str,
    grid: [u32; 2],
    label: [f64; 2],
    left: f64,
) -> u64 {
    let source = dir.join(format!("{name}-source.pdf"));
    engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [0], "path": source }),
        )
        .await;
    let output = dir.join(format!("{name}.pdf"));
    let spec = json!({
        "kind": "splitGrid", "source": source, "output": output,
        "cols": grid[0], "rows": grid[1],
        "margins": { "top": 0.0, "right": 0.0, "bottom": 0.0, "left": left },
        "labelSize": label,
    });
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": output }))
        .await;
    assert_eq!(opened["pageCount"], grid[0] * grid[1], "{opened}");
    opened["docId"].as_u64().unwrap()
}

/// 按网格拆分会把条码缩得很小：A4 页上 6 个默认大小的 Code 128（模块 1 pt）按 3 × 2 拆成 30、25、20 mm 见方的标签，
/// 缩到 20%、17%、13%，模块只有 0.07、0.06、0.05 mm。拆出来的每一页单独查（没有打印设置，203 dpi 的标签打印机）：
/// 条码都找得到，位置和模块宽度对，报 `smallModule`。6 个条码在 A4 页上的小数位置各不相同，缩小之后落在像素里的位置
/// （采样相位）也各不相同。原页面那一遍以前固定 600 dpi，这样的模块只有 1–1.7 个像素，有的页找得到、有的找不到，
/// 界面说“没有找到条码”；现在小页面按 2400 dpi 渲染，模块有 4–7 个像素。
#[tokio::test]
async fn print_check_finds_the_barcodes_on_labels_shrunk_by_a_grid_split() {
    let dir = TempDir::new("check-shrunk-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    let (page_width, page_height) = (595.28, 841.89);
    // 每个条码在格子里的小数位置：横向、纵向各取一个，6 个互不相同
    let phases = [0.0, 0.13, 0.29, 0.41, 0.57, 0.83];
    let components: Vec<(&str, Value, [f64; 2])> = (0..6)
        .map(|index| {
            let (col, row) = ((index % 3) as f64, (index / 3) as f64);
            (
                "code128",
                json!({ "content": format!("SAMPLE-{:04}", index + 1) }),
                [
                    12.0 + col * 198.0 + phases[index],
                    page_height - 20.0 - row * 421.0 - phases[(index + 3) % 6],
                ],
            )
        })
        .collect();
    let a4 = blank_with_components(
        &mut engine,
        &dir,
        "a4.pdf",
        [page_width, page_height],
        &components,
    )
    .await;
    let mut sources = Vec::new();
    for index in 0..6 {
        sources.push(component_bbox(&mut engine, a4, index).await);
    }

    // (标签边长 mm, 拆分时的左页边距 pt)：左页边距让同样的条码落在不同的小数位置
    let mut found = 0;
    for (label_mm, left) in [
        (30.0, 0.0),
        (25.0, 0.0),
        (20.0, 0.0),
        (30.0, 0.37),
        (20.0, 0.71),
    ] {
        let label = label_mm / MM_PER_PT;
        let name = format!("labels-{label_mm}-{left}");
        let labels =
            split_into_labels(&mut engine, &dir, a4, &name, [3, 2], [label, label], left).await;
        // 一格有多大，缩多少：等比缩到放得下，居中
        let cell = [(page_width - left) / 3.0, page_height / 2.0];
        let scale = (label / cell[0]).min(label / cell[1]);
        for (index, source) in sources.iter().enumerate() {
            let what = format!("{label_mm} mm、左边距 {left} pt、第 {} 个", index + 1);
            let mut params = check_params(labels);
            params["pageId"] = json!(index);
            let result = engine.call(method::PRINT_CHECK, params).await;
            let barcodes = result["barcodes"].as_array().unwrap();
            assert_eq!(barcodes.len(), 1, "{what}：{result}");
            let barcode = &barcodes[0];
            assert_eq!(barcode["symbology"], "code128", "{what}");
            assert_eq!(
                barcode["text"],
                format!("SAMPLE-{:04}", index + 1),
                "{what}"
            );
            found += 1;

            // 模块是 1 pt，缩小之后就是 scale pt；实测差不到 0.0003 mm，断言放到 0.001 mm
            let expected_mm = MM_PER_PT * scale;
            let measured = barcode["moduleMm"]
                .as_f64()
                .unwrap_or_else(|| panic!("{what}：没有量出模块宽度：{barcode}"));
            assert!(
                (measured - expected_mm).abs() <= 0.001,
                "{what}：模块宽度应该是 {expected_mm:.4} mm，量出 {measured:.4} mm"
            );
            // 模块比建议的 0.25 mm 小得多；203 dpi 的点是 0.125 mm，模块不到一个点，打出来读不出来
            let small = barcode["problems"]
                .as_array()
                .unwrap()
                .iter()
                .find(|problem| problem["kind"] == "smallModule")
                .unwrap_or_else(|| panic!("{what}：应该有 smallModule：{barcode}"));
            assert_eq!(small["recommendedMm"].as_f64().unwrap(), 0.25, "{what}");
            assert!(has_problem(barcode, "unreadable"), "{what}：{barcode}");
            assert!(!has_problem(barcode, "cut"), "{what}：{barcode}");

            // 位置：格子缩小之后居中放在标签上，条码在格子里的位置跟着缩
            let [left_pt, bottom, right_pt, top] = *source;
            let (cell_col, cell_row) = ((index % 3) as f64, (index / 3) as f64);
            let x =
                (label - cell[0] * scale) / 2.0 + (left_pt - (left + cell_col * cell[0])) * scale;
            let y = (label - cell[1] * scale) / 2.0
                + ((page_height - top) - cell_row * cell[1]) * scale;
            assert_rect_near(
                &barcode["rect"],
                [
                    x,
                    y,
                    x + (right_pt - left_pt) * scale,
                    y + (top - bottom) * scale,
                ],
                0.1,
                &what,
            );
        }
    }
    assert_eq!(found, 30);
}

/// 量一量原页面那一遍找得到的下限（不断言，只打印；要发布版才跑得快）：默认大小的 Code 128（模块 1 pt）缩到各种
/// 模块宽度，放在 A4、A5、4 × 6 英寸、100 × 100 mm、30 × 30 mm 的页面上，每种 6 个小数位置，有几个找得到、
/// 找得到的里面几个打印出来读不出（203 dpi、标签模式、没有打印设置）：
/// `cargo test --release -p magpdf-engine-proc print_check_detection_limits -- --ignored --nocapture`。
#[tokio::test]
#[ignore = "只量下限"]
async fn print_check_detection_limits() {
    let dir = TempDir::new("check-limit-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    let pages: [(&str, [f64; 2]); 5] = [
        ("A4", [595.28, 841.89]),
        ("A5", [419.53, 595.28]),
        ("4 × 6 英寸", [288.0, 432.0]),
        ("100 × 100 mm", [100.0 / MM_PER_PT, 100.0 / MM_PER_PT]),
        ("30 × 30 mm", [30.0 / MM_PER_PT, 30.0 / MM_PER_PT]),
    ];
    for (name, page) in pages {
        let dpi = magpdf_print::barcode::grid::page_dpi(page);
        eprintln!(
            "== {name}，原页面那一遍 {dpi:.0} dpi（每个像素 {:.4} pt）",
            72.0 / dpi
        );
        for module_mm in [0.2, 0.15, 0.12, 0.1, 0.09, 0.08, 0.07, 0.06, 0.05, 0.04] {
            // 缩小的倍数：先在 `页面 / scale` 那么大的页上放默认大小的条码（模块 1 pt），再拆成一页（1 × 1，标签尺寸就是页面）
            let scale = module_mm / MM_PER_PT;
            let (width, height) = (156.0 * scale, 36.0 * scale);
            let cols = (((page[0] - 6.0) / (width + 6.0)) as usize).clamp(1, 6);
            let rows = 6_usize.div_ceil(cols);
            if 4.0 + rows as f64 * (height + 4.0) > page[1] {
                eprintln!("   模块 {module_mm} mm：页面放不下 6 个条码，跳过");
                continue;
            }
            let pixel = 72.0 / dpi;
            let components: Vec<(&str, Value, [f64; 2])> = (0..6)
                .map(|index| {
                    // 标签上的位置（pt，左上角）：每个条码比上一个多错开一点点，在一个像素里均匀地分散开
                    let fraction =
                        |step: f64, start: f64| (start + index as f64 * step).fract() * pixel;
                    let x = 3.0 + (index % cols) as f64 * (width + 6.0) + fraction(0.618_034, 0.1);
                    let y = 4.0 + (index / cols) as f64 * (height + 4.0) + fraction(0.381_966, 0.3);
                    (
                        "code128",
                        json!({ "content": format!("SAMPLE-{:04}", index + 1) }),
                        // 源页面是标签的 1 / scale 倍大，位置也放大
                        [x / scale, (page[1] - y) / scale],
                    )
                })
                .collect();
            let source_size = [page[0] / scale, page[1] / scale];
            let source = blank_with_components(
                &mut engine,
                &dir,
                &format!("{name}-{module_mm}-large.pdf").replace(' ', "_"),
                source_size,
                &components,
            )
            .await;
            let label = split_into_labels(
                &mut engine,
                &dir,
                source,
                &format!("{name}-{module_mm}").replace(' ', "_"),
                [1, 1],
                page,
                0.0,
            )
            .await;
            let started = Instant::now();
            let result = engine.call(method::PRINT_CHECK, check_params(label)).await;
            let barcodes = result["barcodes"].as_array().unwrap();
            let unreadable = barcodes
                .iter()
                .filter(|barcode| has_problem(barcode, "unreadable"))
                .count();
            let measured: Vec<String> = barcodes
                .iter()
                .map(|barcode| {
                    barcode["moduleMm"]
                        .as_f64()
                        .map_or("-".to_owned(), |mm| format!("{mm:.3}"))
                })
                .collect();
            eprintln!(
                "   模块 {module_mm} mm（{:.2} 个像素）：找到 {}/6，其中读不出 {unreadable}，量出的模块 {}；{:.0} ms",
                module_mm / 25.4 * dpi,
                barcodes.len(),
                measured.join(" "),
                started.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}

/// 量一页查多久（不断言快慢，要发布版才有意义）：
/// `cargo test --release -p magpdf-engine-proc print_check_timing -- --ignored --nocapture`。
#[tokio::test]
#[ignore = "只量时间"]
async fn print_check_timing() {
    let dir = TempDir::new("check-time-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    // 4 × 6 英寸标签：Code 128、QR、Data Matrix 各一个，203 dpi，没有打印设置
    let label = blank_with_components(
        &mut engine,
        &dir,
        "label.pdf",
        [288.0, 432.0],
        &label_components(),
    )
    .await;
    // A4：四行，每行 Code 128、QR、Data Matrix、PDF417、EAN-13
    let mut components = Vec::new();
    for row in 0..4 {
        let top = 800.0 - f64::from(row) * 190.0;
        components.extend([
            (
                "code128",
                json!({ "content": format!("BOX-{row:04}"), "size": 36.0 }),
                [30.0, top],
            ),
            (
                "qr",
                json!({ "content": format!("MAG-QR-{row:04}") }),
                [160.0, top],
            ),
            (
                "datamatrix",
                json!({ "content": format!("MAG-DM-{row:04}") }),
                [250.0, top],
            ),
            (
                "pdf417",
                json!({ "content": format!("MAG-PDF417-{row:04} 0123456789") }),
                [330.0, top],
            ),
            ("ean13", json!({ "content": "590123412345" }), [450.0, top]),
        ]);
    }
    let a4 =
        blank_with_components(&mut engine, &dir, "a4.pdf", [595.28, 841.89], &components).await;

    let time = |what: &str, started: Instant, result: &Value| {
        eprintln!(
            "{what}：{:.0} ms，{} 个条码",
            started.elapsed().as_secs_f64() * 1000.0,
            result["barcodes"].as_array().unwrap().len()
        );
    };
    // 先热一遍（第一次要把 PDFium、字体这些起来）
    engine.call(method::PRINT_CHECK, check_params(label)).await;
    let started = Instant::now();
    let result = engine.call(method::PRINT_CHECK, check_params(label)).await;
    time(
        "4 × 6 英寸标签、203 dpi、没有打印设置（原页面那一遍约 816 dpi）",
        started,
        &result,
    );

    // 30 × 30 mm 的小标签：原页面那一遍 2400 dpi，约 800 万个像素
    let small = blank_with_components(
        &mut engine,
        &dir,
        "small.pdf",
        [85.04, 85.04],
        &[("code128", json!({ "content": "A1" }), [10.0, 70.0])],
    )
    .await;
    engine.call(method::PRINT_CHECK, check_params(small)).await;
    let started = Instant::now();
    let result = engine.call(method::PRINT_CHECK, check_params(small)).await;
    time(
        "30 × 30 mm 小标签、203 dpi、没有打印设置（原页面那一遍 2400 dpi）",
        started,
        &result,
    );

    let a4_params = |label_mode: bool| {
        let mut params = check_params_on(a4, [595.28, 841.89], [14.17, 14.17, 581.11, 827.72]);
        params["dpi"] = json!([600, 600]);
        params["label"] = json!(label_mode);
        params
    };
    for (what, label_mode) in [
        ("A4、600 dpi 打印机、普通文档（只有原页面这一遍）", false),
        ("A4、600 dpi 打印机、标签模式（两遍）", true),
    ] {
        let started = Instant::now();
        let result = engine
            .call(method::PRINT_CHECK, a4_params(label_mode))
            .await;
        time(what, started, &result);
    }

    // 最坏的情况：满页碎成一片的小方块（像一页很密的文字或者网点），没有条码，读码要在每一行上白费功夫
    let mut state = 12_345_u32;
    let mut content = String::new();
    for _ in 0..40_000 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let (x, y) = ((state >> 8) % 560, (state >> 18) % 800);
        content.push_str(&format!(
            "{} {} {} 2 re f\n",
            14 + x,
            14 + y,
            1 + (state >> 4) % 6
        ));
    }
    let busy = write_plain_pdf(&dir, "busy.pdf", "[0 0 595.28 841.89]", &content, None);
    let busy = open_path(&mut engine, &busy).await;
    for (what, label_mode) in [
        ("A4、600 dpi、满页碎片、没有条码、普通文档（一遍）", false),
        ("A4、600 dpi、满页碎片、没有条码、标签模式（两遍）", true),
    ] {
        let mut params = check_params_on(busy, [595.28, 841.89], [14.17, 14.17, 581.11, 827.72]);
        params["dpi"] = json!([600, 600]);
        params["label"] = json!(label_mode);
        let started = Instant::now();
        let result = engine.call(method::PRINT_CHECK, params).await;
        time(what, started, &result);
    }
    // 小页面的最坏情况：4 × 6 英寸（原页面那一遍约 816 dpi，1600 万个像素）满页碎片，密度和上面的 A4 一样
    let mut content = String::new();
    for _ in 0..10_000 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let (x, y) = ((state >> 8) % 260, (state >> 18) % 400);
        content.push_str(&format!(
            "{} {} {} 2 re f\n",
            14 + x,
            14 + y,
            1 + (state >> 4) % 6
        ));
    }
    let busy_label = write_plain_pdf(&dir, "busy-label.pdf", "[0 0 288 432]", &content, None);
    let busy_label = open_path(&mut engine, &busy_label).await;
    let started = Instant::now();
    let result = engine
        .call(method::PRINT_CHECK, check_params(busy_label))
        .await;
    time(
        "4 × 6 英寸、203 dpi、满页碎片、没有条码（原页面那一遍约 816 dpi）",
        started,
        &result,
    );
}

/// 真打印的测试用的打印机：到文件的 Microsoft Print to PDF，Windows 10 以后默认都装着。
const PRINT_TO_PDF: &str = "Microsoft Print to PDF";

/// 真打印的测试一个一个来，见 [`print_to_pdf`]。
static PRINTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 占住 Microsoft Print to PDF，拿到的东西丢掉之前别的测试打不了；这台机器没有它时是 `None`，真打印的测试跳过。
///
/// 要排队，是因为 Windows 的转换服务刚启动时同时来两个任务，会丢掉其中一个：任务进程这边一切正常，输出文件却
/// 一直没有内容，系统的打印日志（PrintService/Admin，事件 372）里记着 0x88985006。
async fn print_to_pdf() -> Option<tokio::sync::MutexGuard<'static, ()>> {
    let installed = magpdf_print::win::list_printers()
        .is_ok_and(|printers| printers.iter().any(|p| p.name == PRINT_TO_PDF));
    if !installed {
        eprintln!("这台机器没有 {PRINT_TO_PDF}，跳过真打印的测试");
        return None;
    }
    Some(PRINTING.lock().await)
}

/// 打印设置：A4 纸（纸张编号 9）、实际大小、彩色、一份。
fn print_settings(printer: &str) -> Value {
    json!({
        "printer": printer, "devmode": null, "paperId": 9,
        "copies": 1, "collate": false,
        "scale": { "mode": "actual" }, "duplex": "none", "color": "color",
        "annotations": "docAndAnnots", "offsetMm": [0, 0],
        "asImage": false, "label": false,
    })
}

/// 起一个任务进程，把一行任务交给它（和主进程一样：写进标准输入就关掉）。
fn start_job(spec: &Value) -> Child {
    use std::io::Write;
    let mut job = Command::new(env!("CARGO_BIN_EXE_magpdf-engine"))
        .arg("--job")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    writeln!(job.stdin.take().unwrap(), "{spec}").unwrap();
    job
}

/// 等任务进程做完，返回它写的每一行和退出码是不是 0。
fn finish_job(mut job: Child) -> (Vec<Value>, bool) {
    use std::io::{BufRead, BufReader};
    let lines = BufReader::new(job.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    (lines, job.wait().unwrap().success())
}

/// 等打印出来的 PDF 写完：Print to PDF 在任务结束之后才转换、写文件，要等一会儿。页数对了才算写完。
async fn wait_for_printed_pdf(engine: &mut Engine, path: &std::path::Path, pages: u64) -> u64 {
    let started = Instant::now();
    loop {
        let id = engine.send(method::DOC_OPEN, json!({ "path": path })).await;
        if let Ok(info) = engine.response(id).await.1
            && info["pageCount"] == pages
        {
            return info["docId"].as_u64().unwrap();
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "等不到打印出来的 PDF（{pages} 页），文件大小：{:?}",
            std::fs::metadata(path).map(|meta| meta.len())
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// 打印任务最后一行 `done`：一遍送的页数；带着打印队列里的任务编号。
fn printed_pages(line: &Value) -> u64 {
    assert!(
        line["done"]["spoolJob"].as_u64().is_some_and(|job| job > 0),
        "{line}"
    );
    line["done"]["pages"].as_u64().unwrap()
}

/// 任务进程打印：一页一行进度，`total` 是要送的总页数（自己重复份数的话是页数乘份数），最后 `done.pages` 是一遍
/// 的页数；打出来的页数、纸张都对。
#[tokio::test]
async fn print_job_sends_every_page_and_reports_progress() {
    let Some(_printing) = print_to_pdf().await else {
        return;
    };
    let dir = TempDir::new("printjob-e2e");
    let source = write_pages_pdf(
        &dir,
        "source.pdf",
        &[
            ("[0 0 595.28 841.89]", "1 0 0 rg 100 700 100 50 re f"),
            ("[0 0 841.89 595.28]", "0 0 1 rg 100 400 100 50 re f"),
        ],
        None,
    );
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    // 一份：两页，横的那页转 90° 放进竖的 A4
    let single = dir.join("single.pdf");
    let spec = json!({
        "kind": "print", "source": source,
        "settings": print_settings(PRINT_TO_PDF), "output": single,
    });
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    assert_eq!(
        lines[..2],
        [
            json!({ "progress": { "done": 1, "total": 2 } }),
            json!({ "progress": { "done": 2, "total": 2 } }),
        ]
    );
    assert_eq!((lines.len(), printed_pages(&lines[2])), (3, 2), "{lines:?}");
    let doc_id = wait_for_printed_pdf(&mut engine, &single, 2).await;
    let pages = engine
        .call(
            method::DOC_SNAPSHOT,
            json!({ "docId": doc_id, "pageIds": [0, 1] }),
        )
        .await;
    for page in pages["pages"].as_array().unwrap() {
        // Print to PDF 写出来的 A4 是 595.32 × 841.92（按 1/100 mm 取整），差不到 0.1 pt
        let (width, height) = (
            page["width"].as_f64().unwrap(),
            page["height"].as_f64().unwrap(),
        );
        assert!((width - 595.28).abs() < 0.1, "A4 的宽 {width}");
        assert!((height - 841.89).abs() < 0.1, "A4 的高 {height}");
    }

    // 两份：Print to PDF 的驱动一次只收一份，自己重复，进度的总数是 4，完成的页数还是一遍的 2
    let mut settings = print_settings(PRINT_TO_PDF);
    settings["copies"] = json!(2);
    settings["collate"] = json!(true);
    let double = dir.join("double.pdf");
    let spec = json!({
        "kind": "print", "source": source, "settings": settings, "output": double,
    });
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(lines[3], json!({ "progress": { "done": 4, "total": 4 } }));
    assert_eq!(printed_pages(&lines[4]), 2, "{lines:?}");
    wait_for_printed_pdf(&mut engine, &double, 4).await;
}

/// 任务进程做不成时，最后一行是 `failed`，说明是中文、能直接给用户看，退出码不是 0。
#[tokio::test]
async fn print_job_failures_are_explained_in_chinese() {
    let dir = TempDir::new("printjob-bad-e2e");
    let source = write_plain_pdf(
        &dir,
        "source.pdf",
        "[0 0 595.28 841.89]",
        "1 0 0 rg 100 700 100 50 re f",
        None,
    );
    let output = dir.join("never.pdf");
    let printing = print_to_pdf().await;
    // 一个用例：改一处打印设置（或者别的），期望的报错里该有哪句话
    let case = |what: &'static str, change: &dyn Fn(&mut Value), expected: &'static str| {
        let mut spec = json!({
            "kind": "print", "source": source,
            "settings": print_settings(PRINT_TO_PDF), "output": output,
        });
        change(&mut spec);
        (what, spec, expected)
    };
    let mut cases = vec![
        case(
            "没有这台打印机",
            &|spec| spec["settings"]["printer"] = json!("没有这台打印机"),
            "找不到打印机",
        ),
        case(
            "份数是 0",
            &|spec| spec["settings"]["copies"] = json!(0),
            "份数要在 1 到 999 之间",
        ),
        case(
            "缩放比例不对",
            &|spec| spec["settings"]["scale"] = json!({ "mode": "custom", "percent": 5000 }),
            "缩放比例",
        ),
        case(
            "要打的页读不到",
            &|spec| spec["source"] = json!(dir.join("没有.pdf")),
            "读不到要打印的页",
        ),
    ];
    if printing.is_some() {
        cases.push(case(
            "驱动设置是乱填的",
            &|spec| spec["settings"]["devmode"] = json!("AAAA"),
            "驱动设置的长度不对",
        ));
        cases.push(case(
            "打印到文件却没有指定文件",
            &|spec| spec["output"] = Value::Null,
            "没有指定要存到哪里",
        ));
        cases.push(case(
            "输出文件夹不存在",
            &|spec| spec["output"] = json!(dir.join("没有这个文件夹").join("x.pdf")),
            "找不到要写入的文件夹",
        ));
    }
    for (what, spec, expected) in cases {
        let (lines, success) = finish_job(start_job(&spec));
        assert!(!success, "{what}");
        let last = lines.last().unwrap_or_else(|| panic!("{what}：没有输出"));
        let message = last["failed"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{what}：最后一行不是 failed：{last}"));
        assert!(message.contains(expected), "{what}：{message}");
    }
    assert!(!output.exists(), "失败的任务不留文件");
}

/// 取消是主进程直接结束任务进程：打到一半被结束，系统的后台处理程序丢掉没有 `EndDoc` 的任务，不会打出半截的
/// 内容，也不会过一会儿又冒出内容。任务还在做的时候输出文件不存在；任务进程被结束之后过一会儿（实测 0.04–0.13
/// 秒）后台处理程序才把它建成一个空文件，之后一直是空的；主进程在取消、失败之后盯着它、把空文件删掉
/// （`magpdf_print::output::remove_empty_output`，桌面程序在取消、失败之后调它；这里直接调，验证它对得上真实的
/// 后台处理程序）。
#[tokio::test]
async fn print_job_killed_midway_prints_nothing_and_leaves_only_an_empty_file() {
    use std::io::{BufRead, BufReader};
    let Some(_printing) = print_to_pdf().await else {
        return;
    };
    let dir = TempDir::new("printjob-kill-e2e");
    // 60 页，作为图像打印（600 dpi 的位图，一页要好一会儿），够在中间结束它
    let pages: Vec<(&str, &str)> = (0..60)
        .map(|_| ("[0 0 595.28 841.89]", "1 0 0 rg 100 700 100 50 re f"))
        .collect();
    let source = write_pages_pdf(&dir, "source.pdf", &pages, None);
    let output = dir.join("killed.pdf");
    let mut settings = print_settings(PRINT_TO_PDF);
    settings["asImage"] = json!(true);
    let spec = json!({
        "kind": "print", "source": source, "settings": settings, "output": output,
    });
    let mut job = start_job(&spec);
    let mut lines = BufReader::new(job.stdout.take().unwrap()).lines();
    // 等到送完两页，再结束
    for expected in 1..=2 {
        let line: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        assert_eq!(line["progress"]["done"], expected, "{line}");
    }
    job.kill().unwrap();
    job.wait().unwrap();
    // 主进程的清理：结束之后马上开始盯（这时后台处理程序还没把输出文件建出来），盯到它建出空文件、把它删掉
    magpdf_print::output::remove_empty_output(&output);
    assert!(!output.exists(), "被结束的打印任务留下的空文件要被删掉");
    // 删掉之后后台处理程序也不会再冒出文件，更不会写出内容
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!output.exists(), "被结束的打印任务不该再冒出文件");
    }
}

// ---------------------------------------------------------------- 内置标签模板（《货代业务规则》第 2 节）

/// 四个内置模板的编号和名字，按列出的先后；页数、页面大小（pt）。
const BUILTIN_TEMPLATES: [(&str, &str, u64, [f64; 2]); 4] = [
    ("carton-mark", "箱唛（主唛、侧唛）", 2, [283.46, 283.46]),
    ("warehouse-receipt", "进仓标签", 1, [283.46, 283.46]),
    ("air-cargo", "空运货物标签", 1, [283.46, 425.2]),
    ("sorting", "分拣标签", 1, [283.46, 425.2]),
];

/// 每个模板里该有的条码（条码里的内容）：进仓编号、内部单号是文本加一维码，空运主单号是空运单号组件带的条码
/// （11 位数字，不带连字符，也不加件序号）；箱唛没有条码。
fn builtin_barcodes(id: &str) -> &'static [&'static str] {
    match id {
        "warehouse-receipt" => &["202608150001"],
        "air-cargo" => &["99912345675"],
        "sorting" => &["NB2608150001"],
        _ => &[],
    }
}

/// 标签每一页的 `print.check` 参数：页面就是纸、实际大小、203 dpi、标签模式。
fn check_params_of_page(doc_id: u64, page: u64) -> Value {
    let mut params = check_params(doc_id);
    params["pageId"] = json!(page);
    params
}

/// 一页上的全部对象（`obj.list`）。
async fn objects_of_page(engine: &mut Engine, doc_id: u64, page: u64) -> Vec<Value> {
    let list = engine
        .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": page }))
        .await;
    list.as_array().unwrap().clone()
}

/// 页面上是组件的对象。
fn components_of(objects: &[Value]) -> Vec<&Value> {
    objects.iter().filter(|o| o.get("comp").is_some()).collect()
}

/// 内置模板的列表：四项，顺序固定；缩略图是能解开的 PNG，画着东西；再问一次，结果一样。
#[tokio::test]
async fn builtin_templates_are_listed_in_a_fixed_order_with_thumbnails() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let listed = engine.call(method::TEMPLATE_BUILTINS, json!({})).await;
    let items = listed.as_array().expect("返回数组");
    assert_eq!(items.len(), 4, "{listed}");
    for (item, (id, name, pages, [width, height])) in items.iter().zip(BUILTIN_TEMPLATES) {
        assert_eq!(item["id"], id);
        assert_eq!(item["name"], name);
        assert_eq!(item["category"], "标签", "{id}");
        assert_eq!(item["pageCount"], pages, "{id}");
        assert_close(&item["pageWidth"], width, id);
        assert_close(&item["pageHeight"], height, id);
        let png = STANDARD
            .decode(
                item["thumbnail"]
                    .as_str()
                    .unwrap_or_else(|| panic!("{id} 没有缩略图")),
            )
            .unwrap();
        let thumbnail = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8();
        // 装进 192×192 的框，保持比例；画着字和条码，不是白纸
        assert!(
            thumbnail.width() <= 192 && thumbnail.height() <= 192,
            "{id}"
        );
        let ratio = f64::from(thumbnail.width()) / f64::from(thumbnail.height());
        assert!(
            (ratio - width / height).abs() < 0.02,
            "{id}：比例不对（{}×{}）",
            thumbnail.width(),
            thumbnail.height()
        );
        let dark = thumbnail.pixels().filter(|p| p.0[0] < 100).count();
        assert!(
            dark > 200,
            "{id}：缩略图上几乎没有东西（{dark} 个深色像素）"
        );
    }
    let again = engine.call(method::TEMPLATE_BUILTINS, json!({})).await;
    assert_eq!(again, listed, "第二次问结果不一样");
}

/// 做成文档：没有历史，页数、尺寸对，组件都认得，条码一个不少、内容对、一个问题都没有；能改参数；
/// 编号不认识时报参数不合法，不留文件。
#[tokio::test]
async fn builtin_templates_become_documents_whose_barcodes_read() {
    let dir = TempDir::new("builtin-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for (id, _, pages, size) in BUILTIN_TEMPLATES {
        let path = dir.join(format!("{id}.pdf"));
        engine
            .call(
                method::DOC_CREATE_BUILTIN,
                json!({ "path": path, "id": id }),
            )
            .await;
        let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
        let snapshot = engine
            .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
            .await;
        assert_eq!(snapshot["version"], 0, "{id}");
        let sizes = page_sizes(&mut engine, doc_id).await;
        assert_eq!(sizes.len() as u64, pages, "{id}");
        for (width, height) in sizes {
            assert!(
                (width - size[0]).abs() < 0.01 && (height - size[1]).abs() < 0.01,
                "{id}：{width} × {height}"
            );
        }
        let history = engine
            .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
            .await;
        assert_eq!(history, json!({ "entries": [], "current": 0 }), "{id}");

        // 定义里每个组件都在，种类对得上
        let template = magpdf_engine::builtin::find(id)
            .unwrap()
            .expect("有这个模板");
        let mut found_barcodes = Vec::new();
        for (page, items) in template.pages.iter().enumerate() {
            let objects = objects_of_page(&mut engine, doc_id, page as u64).await;
            let kinds: Vec<&str> = components_of(&objects)
                .iter()
                .map(|o| o["comp"]["type"].as_str().unwrap())
                .collect();
            let expected: Vec<&str> = items
                .iter()
                .filter_map(|item| match item {
                    magpdf_engine::builtin::Item::Component { kind, .. } => Some(kind.name()),
                    magpdf_engine::builtin::Item::Rule { .. } => None,
                })
                .collect();
            assert_eq!(kinds, expected, "{id} 第 {} 页", page + 1);

            let result = engine
                .call(
                    method::PRINT_CHECK,
                    check_params_of_page(doc_id, page as u64),
                )
                .await;
            for barcode in result["barcodes"].as_array().unwrap() {
                assert_eq!(barcode["symbology"], "code128", "{id}：{barcode}");
                assert_eq!(barcode["problems"], json!([]), "{id}：{barcode}");
                let module = barcode["moduleMm"].as_f64().unwrap();
                assert!((module - MM_PER_PT).abs() <= 0.01, "{id}：模块 {module} mm");
                found_barcodes.push(barcode["text"].as_str().unwrap().to_owned());
            }
        }
        assert_eq!(found_barcodes, builtin_barcodes(id), "{id}");

        // 组件还能改：第一个文本组件换个内容
        let objects = objects_of_page(&mut engine, doc_id, 0).await;
        let text = components_of(&objects)
            .into_iter()
            .find(|o| o["comp"]["type"] == "text")
            .expect("每个模板都有文本");
        let (version, _) = engine
            .edit(
                method::COMP_UPDATE,
                json!({
                    "docId": doc_id, "baseVersion": 0, "compId": text["id"],
                    "params": { "content": "CHANGED" },
                }),
            )
            .await;
        assert_eq!(version, 1, "{id}");
    }

    let missing = dir.join("没有.pdf");
    for (params, what) in [
        (json!({ "path": missing, "id": "nope" }), "不认识的编号"),
        (json!({ "path": missing, "id": "" }), "空的编号"),
        (
            json!({ "path": missing, "id": "builtin:sorting" }),
            "带前缀的编号",
        ),
    ] {
        let error = engine.call_err(method::DOC_CREATE_BUILTIN, params).await;
        assert_eq!(
            error["code"],
            ErrorCode::InvalidArgument.code(),
            "{what}：{error}"
        );
        assert!(!missing.exists(), "{what}：出错不留文件");
    }
}

/// 按序号批量生成 1000 张：检查通过，任务进程在 30 秒内做完，页数是 1000 乘模板的页数，抽第 1、500、1000 张看序号，
/// 条码照样读得出来。每个模板的用时打出来（`cargo test --release -- --nocapture` 看）。
#[tokio::test]
async fn builtin_templates_generate_a_thousand_labels_in_time() {
    const TOTAL: u64 = 1000;
    let dir = TempDir::new("builtin-batch-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for (id, _, pages, _) in BUILTIN_TEMPLATES {
        let path = dir.join(format!("{id}.pdf"));
        engine
            .call(
                method::DOC_CREATE_BUILTIN,
                json!({ "path": path, "id": id }),
            )
            .await;
        let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
        let checked = engine
            .call(
                method::BATCH_CHECK,
                json!({ "docId": doc_id, "total": TOTAL, "start": 1, "step": 1 }),
            )
            .await;
        assert_eq!(checked["problemCount"], 0, "{id}：{checked}");
        assert_eq!(checked["total"], TOTAL, "{id}");
        assert_eq!(checked["pages"], pages, "{id}");
        assert_eq!(
            checked["preview"].as_array().unwrap().last().unwrap()["n"],
            TOTAL,
            "{id}"
        );
        let source = dir.join(format!("{id}-source.pdf"));
        let prepared = engine
            .call(
                method::BATCH_PREPARE,
                json!({ "docId": doc_id, "path": source, "total": TOTAL, "start": 1, "step": 1 }),
            )
            .await;
        assert_eq!(prepared["pages"], pages, "{id}");

        let output = dir.join(format!("{id}-1000.pdf"));
        let started = Instant::now();
        let (lines, success) = finish_job(start_job(&json!({
            "kind": "batchSerial", "source": source, "output": output,
            "total": TOTAL, "start": 1, "step": 1,
        })));
        let elapsed = started.elapsed();
        println!("内置模板 {id}：生成 {TOTAL} 张用了 {elapsed:.2?}");
        assert!(success, "{id}：{:?}", lines.last());
        assert_eq!(
            lines.last().unwrap(),
            &json!({ "done": { "pages": TOTAL * pages } }),
            "{id}"
        );
        assert!(
            elapsed < Duration::from_secs(30),
            "{id}：生成 {TOTAL} 张用了 {elapsed:?}，要在 30 秒内"
        );

        let result = engine
            .call(method::DOC_OPEN, json!({ "path": output }))
            .await;
        assert_eq!(result["pageCount"], TOTAL * pages, "{id}");
        let result_id = result["docId"].as_u64().unwrap();
        for n in [1, 500, TOTAL] {
            // 每一张是模板的全部页；序号组件在其中的一页上
            let mut serials = Vec::new();
            for page in 0..pages {
                let page_id = (n - 1) * pages + page;
                let objects = objects_of_page(&mut engine, result_id, page_id).await;
                for comp in components_of(&objects) {
                    if comp["comp"]["type"] == "serial" {
                        serials.push(comp["comp"]["params"].clone());
                    }
                }
                // 条码在共用的固定内容里，每一张照样读得出来
                let checked = engine
                    .call(
                        method::PRINT_CHECK,
                        check_params_of_page(result_id, page_id),
                    )
                    .await;
                let texts: Vec<&str> = checked["barcodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| b["text"].as_str().unwrap())
                    .collect();
                let expected = if page == 0 { builtin_barcodes(id) } else { &[] };
                assert_eq!(texts, expected, "{id} 第 {n} 张第 {} 页", page + 1);
                for barcode in checked["barcodes"].as_array().unwrap() {
                    assert_eq!(barcode["problems"], json!([]), "{id} 第 {n} 张：{barcode}");
                }
            }
            assert_eq!(serials.len(), 1, "{id} 第 {n} 张：{serials:?}");
            assert_eq!(
                serials[0]["extra"]["preview"].as_f64(),
                Some(n as f64),
                "{id}"
            );
            assert_eq!(
                serials[0]["extra"]["total"].as_f64(),
                Some(TOTAL as f64),
                "{id}"
            );
        }
    }
}

// ---- 字体：`font.system`、`edit.setTextFont`、文本组件的字体参数 ----

/// `font.system` 回来的字体表。
async fn system_fonts(engine: &mut Engine) -> Vec<Value> {
    let result = engine.call(method::FONT_SYSTEM, json!({})).await;
    result["fonts"].as_array().expect("fonts 是数组").clone()
}

/// 字体表里按族名找一项。
fn font_named<'a>(fonts: &'a [Value], family: &str) -> Option<&'a Value> {
    fonts.iter().find(|f| f["family"] == family)
}

/// 一个文字对象的文字详情（`obj.get` 的 `text`）。
async fn text_detail(engine: &mut Engine, doc_id: u64, id: u64) -> Value {
    let details = engine
        .call(
            method::OBJ_GET,
            json!({ "docId": doc_id, "ids": [id], "detail": "text" }),
        )
        .await;
    details[0]["text"].clone()
}

/// `edit.setTextFont` 的参数：`change` 里的 `font`、`size` 并进去。
fn set_font_params(doc_id: u64, version: u64, id: u64, change: Value) -> Value {
    let mut params = json!({ "docId": doc_id, "baseVersion": version, "id": id });
    for (key, value) in change.as_object().expect("change 是对象") {
        params[key] = value.clone();
    }
    params
}

/// 系统字体列表（《接口协议》6.10 `font.system`）：每个族一项、有汉字的在前各自按名字排、没有竖排和符号字体；
/// 第一次要扫字体，之后用缓存；扫字体的时候别的请求不用等。
#[tokio::test]
async fn system_fonts_are_listed_once_per_family_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    // 第一次要扫一遍系统字体：和 doc.open 一起发出去，两个都要回来（扫字体不占着 PDFium 线程）
    let started = Instant::now();
    let listing = engine.send(method::FONT_SYSTEM, json!({})).await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    assert!(!engine.objects(doc_id).await.is_empty());
    let (arrived, outcome) = engine.response(listing).await;
    let first_time = arrived.duration_since(started);
    let first = outcome.expect("font.system 应该成功");
    let started = Instant::now();
    let second = engine.call(method::FONT_SYSTEM, json!({})).await;
    let second_time = started.elapsed();
    let fonts = first["fonts"].as_array().expect("fonts 是数组");
    println!(
        "font.system：第一次（和 doc.open 同时发）{first_time:.2?}，{} 个族；第二次 {second_time:.2?}",
        fonts.len()
    );
    assert_eq!(second, first, "字体列表只扫一次，两次回的一样");
    assert!(
        first_time < Duration::from_secs(5),
        "第一次用了 {first_time:?}"
    );
    assert!(
        second_time < Duration::from_secs(1),
        "第二次用了 {second_time:?}"
    );
    assert!(!fonts.is_empty(), "系统里总有几款字体");

    // 每一项的字段、族名、别名
    let mut seen = std::collections::BTreeSet::new();
    for font in fonts {
        let mut keys: Vec<&str> = font
            .as_object()
            .expect("每项是对象")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        // 内置字体多一项 builtin：常规体、粗体（有的话）的文件名
        if let Some(builtin) = font.get("builtin") {
            keys.retain(|key| *key != "builtin");
            let files = builtin.as_object().expect("builtin 是对象");
            assert!(
                files.keys().all(|key| key == "regular" || key == "bold"),
                "{font}"
            );
            for file in files.values() {
                let file = file.as_str().expect("文件名");
                assert!(!file.contains(['/', '\\']), "{font}");
            }
            assert!(files.contains_key("regular"), "{font}");
            assert_eq!(files.contains_key("bold"), font["bold"] == true, "{font}");
        }
        assert_eq!(
            keys,
            ["aliases", "bold", "cjk", "embeddable", "family", "italic"],
            "{font}"
        );
        let family = font["family"].as_str().expect("family 是字符串");
        assert!(!family.is_empty() && !family.starts_with('@'), "{font}");
        assert!(seen.insert(family.to_lowercase()), "族重复了：{font}");
        for alias in font["aliases"].as_array().expect("aliases 是数组") {
            let alias = alias.as_str().expect("别名是字符串");
            assert!(
                !alias.eq_ignore_ascii_case(family),
                "别名里不含族名本身：{font}"
            );
        }
        for flag in ["bold", "cjk", "embeddable", "italic"] {
            assert!(font[flag].is_boolean(), "{flag}：{font}");
        }
    }

    // 有汉字的系统字体、内置字体、别的系统字体，各自按名字（小写、再按原样的码点序）排
    let order: Vec<(u8, String, String)> = fonts
        .iter()
        .map(|f| {
            let group = if f.get("builtin").is_some() {
                1
            } else if f["cjk"] == true {
                0
            } else {
                2
            };
            let family = f["family"].as_str().expect("family");
            (group, family.to_lowercase(), family.to_owned())
        })
        .collect();
    assert!(order.is_sorted(), "{order:?}");

    // 内置字体：引擎列的和本进程里扫出来的一样（没有字体文件时一个都没有），黑体带着常规、粗体两个文件名
    let listed: Vec<&str> = fonts
        .iter()
        .filter(|f| f.get("builtin").is_some())
        .map(|f| f["family"].as_str().expect("family"))
        .collect();
    let scanned: Vec<&str> = magpdf_engine::fonts::system_families()
        .iter()
        .filter(|f| f.builtin().is_some())
        .map(|f| f.family.as_str())
        .collect();
    assert_eq!(listed, scanned);
    if let Some(hei) = font_named(fonts, "MagPDF 黑体")
        && hei.get("builtin").is_some()
    {
        assert_eq!(
            hei["builtin"],
            json!({ "regular": "MagPDFHei-Regular.otf", "bold": "MagPDFHei-Bold.otf" })
        );
    }

    // 这台机器上有的话，几个常见的族要合对：中文名做族名、英文名放别名，粗体斜体合进同一项
    if let Some(song) = font_named(fonts, "宋体") {
        assert_eq!(song["cjk"], true, "{song}");
        assert!(
            song["aliases"]
                .as_array()
                .expect("aliases")
                .iter()
                .any(|a| a == "SimSun"),
            "{song}"
        );
    } else {
        println!("这台机器上没有宋体，跳过宋体的检查");
    }
    if let Some(arial) = font_named(fonts, "Arial") {
        assert_eq!(
            (
                &arial["cjk"],
                &arial["bold"],
                &arial["italic"],
                &arial["embeddable"]
            ),
            (&json!(false), &json!(true), &json!(true), &json!(true)),
            "{arial}"
        );
    } else {
        println!("这台机器上没有 Arial，跳过 Arial 的检查");
    }
    if let Some(yahei) = font_named(fonts, "微软雅黑") {
        assert_eq!(
            (&yahei["cjk"], &yahei["bold"]),
            (&json!(true), &json!(true))
        );
    }
}

/// 改普通文字对象的字体、字号（《接口协议》6.5 `edit.setTextFont`）：只改字号、换字体和字号一起改，返回值和再 `obj.get`
/// 一次读到的一样；字体里缺字、没有要的粗体斜体、字号越界各报各的；撤销一步回到原样。
#[tokio::test]
async fn text_font_and_size_are_changed_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let fonts = system_fonts(&mut engine).await;
    let text_id = engine
        .objects(doc_id)
        .await
        .iter()
        .find(|o| o["kind"] == "text")
        .and_then(|o| o["id"].as_u64())
        .expect("样本里有文字");
    let before = text_detail(&mut engine, doc_id, text_id).await;
    assert_eq!(before["font"], "Helvetica");
    assert_eq!(before["editable"], true);

    // 文本组件的字体在组件参数里，不走这条
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "text", "params": { "content": "Label" }, "at": [10, 50],
            }),
        )
        .await;
    let comp_id = placed["compId"].as_u64().unwrap();
    engine.event(event::DOC_CHANGED).await;
    let mut version = 1;
    let mut steps = 0;

    // 只改字号：字体不变，返回值是页面上看到的字号
    let result = engine
        .call(
            method::EDIT_SET_TEXT_FONT,
            set_font_params(doc_id, version, text_id, json!({ "size": 24 })),
        )
        .await;
    version += 1;
    steps += 1;
    assert_eq!(
        result,
        json!({ "version": version, "font": "Helvetica", "size": 24.0 })
    );
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["version"], version, "{changed}");
    assert_eq!(changed["changes"][0]["modified"], json!([text_id]));
    let after = text_detail(&mut engine, doc_id, text_id).await;
    assert_eq!(after["font"], "Helvetica");
    assert_eq!(after["size"], 24.0);
    assert_eq!(after["content"], before["content"]);

    // 换字体和字号一起改：一步，返回值和 obj.get 读到的一样
    let arial = font_named(&fonts, "Arial").filter(|f| f["bold"] == true);
    if arial.is_some() {
        let result = engine
            .call(
                method::EDIT_SET_TEXT_FONT,
                set_font_params(
                    doc_id,
                    version,
                    text_id,
                    json!({ "font": { "family": "Arial", "bold": true }, "size": 14 }),
                ),
            )
            .await;
        version += 1;
        steps += 1;
        assert_eq!(result["version"], version, "{result}");
        assert_eq!(result["size"], 14.0, "{result}");
        let font = result["font"].as_str().expect("font");
        assert!(font.contains("Arial") && font.contains("Bold"), "{result}");
        engine.event(event::DOC_CHANGED).await;
        let after = text_detail(&mut engine, doc_id, text_id).await;
        assert_eq!(
            (&after["font"], &after["size"], &after["content"]),
            (&result["font"], &result["size"], &before["content"])
        );
    } else {
        println!("这台机器上没有带粗体的 Arial，跳过换字体");
    }

    // 说不过去的请求：各报各的，文档一点没动
    let unusable = ErrorCode::FontUnusable.code();
    let invalid = ErrorCode::InvalidArgument.code();
    let missing = engine
        .call_err(
            method::EDIT_SET_TEXT_FONT,
            set_font_params(
                doc_id,
                version,
                text_id,
                json!({ "font": { "family": "不存在的字体" } }),
            ),
        )
        .await;
    assert_eq!(missing["code"], unusable, "{missing}");
    assert_eq!(missing["message"], "系统里没有“不存在的字体”这款字体");
    if let Some(plain) = fonts
        .iter()
        .find(|f| f["italic"] == false && f["embeddable"] == true)
    {
        let family = plain["family"].as_str().expect("family");
        let no_italic = engine
            .call_err(
                method::EDIT_SET_TEXT_FONT,
                set_font_params(
                    doc_id,
                    version,
                    text_id,
                    json!({ "font": { "family": family, "italic": true } }),
                ),
            )
            .await;
        assert_eq!(no_italic["code"], unusable, "{no_italic}");
        assert_eq!(no_italic["message"], format!("{family} 没有斜体"));
    }
    if let Some(locked) = fonts.iter().find(|f| f["embeddable"] == false) {
        let family = locked["family"].as_str().expect("family");
        let refused = engine
            .call_err(
                method::EDIT_SET_TEXT_FONT,
                set_font_params(
                    doc_id,
                    version,
                    text_id,
                    json!({ "font": { "family": family } }),
                ),
            )
            .await;
        assert_eq!(
            refused["code"],
            ErrorCode::FontNotEmbeddable.code(),
            "{refused}"
        );
    } else {
        println!("这台机器上的字体都允许嵌入，跳过不许嵌入的检查");
    }
    for bad in [
        json!({}),
        json!({ "size": 3.9 }),
        json!({ "size": 200.5 }),
        json!({ "size": -1 }),
        json!({ "bogus": 1 }),
    ] {
        let error = engine
            .call_err(
                method::EDIT_SET_TEXT_FONT,
                set_font_params(doc_id, version, text_id, bad.clone()),
            )
            .await;
        assert_eq!(error["code"], invalid, "{bad}：{error}");
    }
    let on_component = engine
        .call_err(
            method::EDIT_SET_TEXT_FONT,
            set_font_params(doc_id, version, comp_id, json!({ "size": 14 })),
        )
        .await;
    assert_eq!(on_component["code"], invalid, "{on_component}");
    let nothing = engine
        .call_err(
            method::EDIT_SET_TEXT_FONT,
            set_font_params(doc_id, version, 999_999, json!({ "size": 14 })),
        )
        .await;
    assert_eq!(
        nothing["code"],
        ErrorCode::ObjectNotFound.code(),
        "{nothing}"
    );
    let stale = engine
        .call_err(
            method::EDIT_SET_TEXT_FONT,
            set_font_params(doc_id, version - 1, text_id, json!({ "size": 14 })),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::VersionConflict.code(), "{stale}");
    // 范围两端都行
    for size in [4, 200] {
        let result = engine
            .call(
                method::EDIT_SET_TEXT_FONT,
                set_font_params(doc_id, version, text_id, json!({ "size": size })),
            )
            .await;
        version += 1;
        steps += 1;
        assert_eq!(result["size"], f64::from(size), "{result}");
        engine.event(event::DOC_CHANGED).await;
    }

    // 汉字：Arial 里没有，报缺哪几个字，不换成别的字体；换成有汉字的字体就行
    let chinese = ["宋体", "微软雅黑", "黑体"]
        .iter()
        .find_map(|name| font_named(&fonts, name))
        .cloned();
    if let Some(chinese) = chinese {
        let (changed_version, _) = engine
            .edit(
                method::EDIT_SET_TEXT,
                json!({ "docId": doc_id, "baseVersion": version, "id": text_id, "text": "上海仓库" }),
            )
            .await;
        version = changed_version;
        steps += 1;
        assert_eq!(
            text_detail(&mut engine, doc_id, text_id).await["content"],
            "上海仓库"
        );
        if arial.is_some() {
            let refused = engine
                .call_err(
                    method::EDIT_SET_TEXT_FONT,
                    set_font_params(
                        doc_id,
                        version,
                        text_id,
                        json!({ "font": { "family": "Arial" } }),
                    ),
                )
                .await;
            assert_eq!(refused["code"], unusable, "{refused}");
            let message = refused["message"].as_str().expect("message");
            assert!(message.contains("Arial"), "{message}");
            for c in "上海仓库".chars() {
                assert!(message.contains(c), "{c} 不在 {message}");
            }
        }
        let family = chinese["family"].as_str().expect("family");
        let result = engine
            .call(
                method::EDIT_SET_TEXT_FONT,
                set_font_params(
                    doc_id,
                    version,
                    text_id,
                    json!({ "font": { "family": family }, "size": 18 }),
                ),
            )
            .await;
        steps += 1;
        assert_eq!(result["size"], 18.0, "{result}");
        engine.event(event::DOC_CHANGED).await;
        let after = text_detail(&mut engine, doc_id, text_id).await;
        assert_eq!(
            (&after["font"], &after["size"], &after["content"]),
            (&result["font"], &result["size"], &json!("上海仓库"))
        );
    } else {
        println!("这台机器上没有常见的中文字体，跳过汉字的检查");
    }

    // 撤销：每一步一次，回到最初的字体、字号、文字
    for _ in 0..steps {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    assert_eq!(text_detail(&mut engine, doc_id, text_id).await, before);
}

/// 文本组件的字体、粗体、斜体、颜色参数（《组件参数定义》4.1）：读得回来；选的字体里缺字时 `comp.substituted`
/// 说换了哪些字、换成哪款（族名和 `font.system` 的一致）；参数不合法报 E_COMP_INVALID 并指到哪个参数；撤销带着走。
#[tokio::test]
async fn text_components_take_font_params_and_report_substitutions_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let fonts = system_fonts(&mut engine).await;
    if !font_named(&fonts, "Arial").is_some_and(|f| f["bold"] == true) {
        println!("这台机器上没有带粗体的 Arial，跳过");
        return;
    }
    let chinese = fonts
        .iter()
        .any(|f| f["cjk"] == true && f["embeddable"] == true);
    let content = if chinese { "ACME 上海" } else { "ACME" };

    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "text",
                "params": {
                    "content": content, "size": 14, "color": "#C62828",
                    "extra": { "font": "Arial", "bold": true },
                },
                "at": [10, 50],
            }),
        )
        .await;
    assert_eq!(placed["checks"], json!([]), "{placed}");
    let comp_id = placed["compId"].as_u64().unwrap();
    engine.event(event::DOC_CHANGED).await;

    let substituted_of =
        |objects: &[Value]| by_id(objects, comp_id)["comp"].get("substituted").cloned();
    let objects = engine.objects(doc_id).await;
    let comp = &by_id(&objects, comp_id)["comp"];
    assert_eq!(comp["params"]["color"], "#C62828");
    assert_eq!(comp["params"]["extra"]["font"], "Arial");
    assert_eq!(comp["params"]["extra"]["bold"], true);
    assert_eq!(comp["params"]["extra"]["italic"], false);
    let substituted = substituted_of(&objects);
    if chinese {
        let substituted = substituted.clone().expect("Arial 里没有汉字，换了字体");
        assert_eq!(substituted["chars"], "上海", "{substituted}");
        let family = substituted["font"].as_str().expect("换上去的字体名");
        assert!(
            font_named(&fonts, family).is_some_and(|f| f["cjk"] == true),
            "换上去的字体应该是字体表里有汉字的一个族：{substituted}"
        );
    } else {
        assert_eq!(substituted, None);
    }

    // 改回自动字体：不再有换字体的说明，其他参数不动
    let (version, _) = engine
        .edit(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 1, "compId": comp_id, "params": { "extra": { "font": "" } } }),
        )
        .await;
    assert_eq!(version, 2);
    let objects = engine.objects(doc_id).await;
    let comp = &by_id(&objects, comp_id)["comp"];
    assert_eq!(comp["params"]["extra"]["font"], "");
    assert_eq!(comp["params"]["extra"]["bold"], true);
    assert_eq!(comp["params"]["color"], "#C62828");
    assert_eq!(substituted_of(&objects), None);

    // 不合法的参数：E_COMP_INVALID，指到哪个参数，说法写给用户看；文档没动
    let invalid_code = ErrorCode::CompInvalid.code();
    let missing = engine
        .call_err(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 2, "compId": comp_id, "params": { "extra": { "font": "不存在的字体" } } }),
        )
        .await;
    assert_eq!(missing["code"], invalid_code, "{missing}");
    let check = &missing["data"]["checks"][0];
    assert_eq!(
        (&check["key"], &check["severity"], &check["message"]),
        (
            &json!("extra.font"),
            &json!("error"),
            &json!("系统里没有“不存在的字体”这款字体")
        ),
        "{missing}"
    );
    if let Some(plain) = fonts
        .iter()
        .find(|f| f["italic"] == false && f["embeddable"] == true)
    {
        let family = plain["family"].as_str().expect("family");
        let no_italic = engine
            .call_err(
                method::COMP_UPDATE,
                json!({
                    "docId": doc_id, "baseVersion": 2, "compId": comp_id,
                    "params": { "extra": { "font": family, "bold": false, "italic": true } },
                }),
            )
            .await;
        assert_eq!(no_italic["code"], invalid_code, "{no_italic}");
        let check = &no_italic["data"]["checks"][0];
        assert_eq!(check["key"], "extra.italic", "{no_italic}");
        assert_eq!(check["message"], format!("{family} 没有斜体"));
    }
    let too_long = engine
        .call_err(
            method::COMP_UPDATE,
            json!({
                "docId": doc_id, "baseVersion": 2, "compId": comp_id,
                "params": { "extra": { "font": "a".repeat(101) } },
            }),
        )
        .await;
    assert_eq!(too_long["data"]["checks"][0]["key"], "extra.font");
    let bad_color = engine
        .call_err(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 2, "compId": comp_id, "params": { "color": "red" } }),
        )
        .await;
    assert_eq!(bad_color["data"]["checks"][0]["key"], "color");
    // 置入时同样：字体不对，对象没有放上去
    let before = engine.objects(doc_id).await.len();
    let refused = engine
        .call_err(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 2, "pageId": 0, "type": "text",
                "params": { "content": "Hi", "extra": { "font": "不存在的字体" } }, "at": [10, 100],
            }),
        )
        .await;
    assert_eq!(refused["code"], invalid_code, "{refused}");
    assert_eq!(engine.objects(doc_id).await.len(), before);

    // 撤销：Arial 和换字体的说明一起回来
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let objects = engine.objects(doc_id).await;
    assert_eq!(
        by_id(&objects, comp_id)["comp"]["params"]["extra"]["font"],
        "Arial"
    );
    assert_eq!(substituted_of(&objects), substituted);
}

/// 批量生成：模板里的文本组件选了字体，每一张都按选的字体重做（内容里的 `{n}` 换成序号），参数原样留在每一张上。
#[tokio::test]
async fn a_batch_keeps_the_font_of_text_components_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let fonts = system_fonts(&mut engine).await;
    if font_named(&fonts, "Arial").is_none() {
        println!("这台机器上没有 Arial，跳过");
        return;
    }
    let dir = TempDir::new("batch-font");
    let blank = dir.join("标签.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": blank, "width": 283.0, "height": 200.0 }),
        )
        .await;
    let opened = engine
        .call(method::DOC_OPEN, json!({ "path": blank }))
        .await;
    let doc_id = opened["docId"].as_u64().unwrap();
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "text",
                "params": {
                    "content": "BOX {n}", "size": 16, "color": "#1565C0",
                    "extra": { "font": "Arial", "bold": true },
                },
                "at": [20, 150],
            }),
        )
        .await;
    let checked = engine
        .call(method::BATCH_CHECK, json!({ "docId": doc_id, "total": 6 }))
        .await;
    assert_eq!(checked["problemCount"], 0, "{checked}");
    let source = dir.join("source.pdf");
    engine
        .call(
            method::BATCH_PREPARE,
            json!({ "docId": doc_id, "path": source, "total": 6, "start": 1, "step": 1 }),
        )
        .await;
    let output = dir.join("结果.pdf");
    let (lines, success) = finish_job(start_job(&json!({
        "kind": "batchSerial", "source": source, "output": output,
        "total": 6, "start": 1, "step": 1,
    })));
    assert!(success, "{lines:?}");
    assert_eq!(lines.last().unwrap(), &json!({ "done": { "pages": 6 } }));

    let result = engine
        .call(method::DOC_OPEN, json!({ "path": output }))
        .await;
    assert_eq!(result["pageCount"], 6);
    let result_id = result["docId"].as_u64().unwrap();
    for page in 0..6u64 {
        let objects = objects_of_page(&mut engine, result_id, page).await;
        let comps = components_of(&objects);
        assert_eq!(comps.len(), 1, "第 {page} 页：{objects:?}");
        let params = &comps[0]["comp"]["params"];
        assert_eq!(params["content"], format!("BOX {}", page + 1));
        assert_eq!(params["extra"]["font"], "Arial");
        assert_eq!(params["extra"]["bold"], true);
        assert_eq!(params["color"], "#1565C0");
    }
}

/// 可见区域是 `[0 0 300 200]` 的页转了 `rotate` 度（0、90、180、270）之后，PDF 用户空间里的点显示在哪里
/// （左上角为原点，x 向右、y 向下，pt）。`PageGeometry::display_matrix` 那张表，这里单独再写一遍。
fn shown_point(rotate: u32, (x, y): (f64, f64)) -> (f64, f64) {
    match rotate {
        0 => (x, 200.0 - y),
        90 => (y, x),
        180 => (300.0 - x, y),
        _ => (200.0 - y, 300.0 - x),
    }
}

/// 反过来：显示坐标的点在 PDF 用户空间里是哪一点，就是界面置入组件时 `at` 要给的值。
fn user_point_of(rotate: u32, (u, v): (f64, f64)) -> [f64; 2] {
    let (x, y) = match rotate {
        0 => (u, 200.0 - v),
        90 => (v, u),
        180 => (300.0 - u, v),
        _ => (300.0 - v, 200.0 - u),
    };
    [x, y]
}

/// 用户空间里的包围盒 `[左, 下, 右, 上]` 显示出来是 `[左, 上, 宽, 高]`。
fn shown_box(rotate: u32, [left, bottom, right, top]: [f64; 4]) -> [f64; 4] {
    let a = shown_point(rotate, (left, bottom));
    let b = shown_point(rotate, (right, top));
    [
        a.0.min(b.0),
        a.1.min(b.1),
        (a.0 - b.0).abs(),
        (a.1 - b.1).abs(),
    ]
}

#[track_caller]
fn assert_shown_near(shown: [f64; 4], expected: [f64; 4], what: &str) {
    assert!(
        shown
            .iter()
            .zip(&expected)
            .all(|(actual, expected)| (actual - expected).abs() <= 0.5),
        "{what}：显示出来的 [左, 上, 宽, 高] 是 {shown:?}，没转的页上是 {expected:?}"
    );
}

/// 转过方向的页（`/Rotate` 90、180、270）上 `comp.place` 的组件：`at` 还是 PDF 用户空间里的点，组件按显示方向摆正，
/// 左上角显示在这一点上，宽高和没转的页上同样参数的组件一样；改参数之后还是这样；撤销、重做和一般的置入一样。
#[tokio::test]
async fn components_placed_on_rotated_pages_stand_upright_over_the_pipe() {
    let dir = TempDir::new("rotated-place-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    // 点下去的地方（显示坐标，pt）：一个文本，一个 Code 128（路径，不是 Form）
    let items = [
        (
            "text",
            json!({ "content": "Hello 123", "size": 14 }),
            (40.0, 30.0),
        ),
        (
            "code128",
            json!({ "content": "BOX-0001", "size": 36 }),
            (40.0, 100.0),
        ),
    ];
    let edits = [
        json!({ "content": "Hi, a longer text", "size": 18 }),
        json!({ "content": "BOX-0001-LONGER", "size": 24 }),
    ];

    // 参照：没转的 300 × 200 的页，同样的组件放在同样的显示位置，改同样的参数
    let on_flat: Vec<(&str, Value, [f64; 2])> = items
        .iter()
        .map(|(kind, params, click)| (*kind, params.clone(), user_point_of(0, *click)))
        .collect();
    let flat = blank_with_components(&mut engine, &dir, "flat.pdf", [300.0, 200.0], &on_flat).await;
    let flat_shown = |objects: &[Value]| -> Vec<[f64; 4]> {
        components_of(objects)
            .into_iter()
            .map(|o| shown_box(0, bbox(o)))
            .collect()
    };
    let objects = objects_of_page(&mut engine, flat, 0).await;
    let flat_placed = flat_shown(&objects);
    assert_eq!(flat_placed.len(), 2);
    let flat_ids: Vec<u64> = components_of(&objects)
        .iter()
        .map(|o| o["id"].as_u64().unwrap())
        .collect();
    for (index, (id, edit)) in flat_ids.iter().zip(&edits).enumerate() {
        engine
            .edit(
                method::COMP_UPDATE,
                json!({ "docId": flat, "baseVersion": 2 + index, "compId": id, "params": edit }),
            )
            .await;
    }
    let flat_edited = flat_shown(&objects_of_page(&mut engine, flat, 0).await);

    let doc_id = engine.open("struct-page-rotate.pdf").await;
    let mut version = 0u64;
    for (page, rotate) in [(0u64, 90u32), (1, 180), (2, 270)] {
        let original = objects_of_page(&mut engine, doc_id, page).await.len();
        let mut ids = Vec::new();
        for (kind, params, click) in &items {
            let placed = engine
                .call(
                    method::COMP_PLACE,
                    json!({
                        "docId": doc_id, "baseVersion": version, "pageId": page, "type": kind,
                        "params": params, "at": user_point_of(rotate, *click),
                    }),
                )
                .await;
            assert_eq!(placed["checks"], json!([]), "{placed}");
            version = placed["version"].as_u64().unwrap();
            ids.push(placed["compId"].as_u64().unwrap());
            engine.event(event::DOC_CHANGED).await;
        }
        let check = |objects: &[Value], expected: &[[f64; 4]], step: &str| {
            for (index, (kind, ..)) in items.iter().enumerate() {
                assert_shown_near(
                    shown_box(rotate, bbox(by_id(objects, ids[index]))),
                    expected[index],
                    &format!("/Rotate {rotate} 的页，{kind}，{step}"),
                );
            }
        };
        let objects = objects_of_page(&mut engine, doc_id, page).await;
        assert_eq!(objects.len(), original + 2);
        check(&objects, &flat_placed, "置入");

        // 改参数：左上角不动，还是正的
        for (index, edit) in edits.iter().enumerate() {
            (version, _) = engine
                .edit(
                    method::COMP_UPDATE,
                    json!({ "docId": doc_id, "baseVersion": version, "compId": ids[index], "params": edit }),
                )
                .await;
        }
        check(
            &objects_of_page(&mut engine, doc_id, page).await,
            &flat_edited,
            "改参数",
        );

        // 撤销两次改参数回到刚置入的样子，再撤销两次置入就没有这两个组件了；重做两次置入又回来
        for _ in 0..2 {
            (version, _) = engine
                .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
                .await;
        }
        check(
            &objects_of_page(&mut engine, doc_id, page).await,
            &flat_placed,
            "撤销改参数",
        );
        for _ in 0..2 {
            (version, _) = engine
                .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
                .await;
        }
        assert_eq!(
            objects_of_page(&mut engine, doc_id, page).await.len(),
            original,
            "/Rotate {rotate} 的页：撤销两次置入"
        );
        for _ in 0..2 {
            (version, _) = engine
                .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
                .await;
        }
        check(
            &objects_of_page(&mut engine, doc_id, page).await,
            &flat_placed,
            "重做置入",
        );
    }
}

// ---- 字体面板：`font.document` ----

/// 问几页用到的字体（`font.document`），返回整个结果。
async fn document_fonts(engine: &mut Engine, doc_id: u64, page_ids: &[u64]) -> Value {
    engine
        .call(
            method::FONT_DOCUMENT,
            json!({ "docId": doc_id, "pageIds": page_ids }),
        )
        .await
}

/// `font.document` 结果里的一页：每款字体的（字体名，状态，个数），按回来的先后。
fn font_rows(page: &Value) -> Vec<(String, String, u64)> {
    page["fonts"]
        .as_array()
        .expect("fonts 是数组")
        .iter()
        .map(|font| {
            (
                font["name"].as_str().expect("name").to_owned(),
                font["state"].as_str().expect("state").to_owned(),
                font["uses"].as_u64().expect("uses"),
            )
        })
        .collect()
}

/// 写成 [`font_rows`] 那样的表，测试里对比用。
fn expected_rows(rows: &[(&str, &str, u64)]) -> Vec<(String, String, u64)> {
    rows.iter()
        .map(|&(name, state, uses)| (name.to_owned(), state.to_owned(), uses))
        .collect()
}

/// 每款字体只有 `name`、`state`、`uses` 和可选的 `family`；`family` 有的话是 `font.system` 里的一个族名。
fn check_font_fields(page: &Value, system: &[Value]) {
    for font in page["fonts"].as_array().expect("fonts 是数组") {
        for key in font.as_object().expect("每款是对象").keys() {
            assert!(
                ["name", "state", "family", "uses"].contains(&key.as_str()),
                "多出来的字段 {key}：{font}"
            );
        }
        assert!(font["uses"].as_u64().is_some_and(|uses| uses > 0), "{font}");
        if let Some(family) = font.get("family") {
            let family = family.as_str().expect("family 是字符串");
            assert!(
                font_named(system, family).is_some(),
                "family 要是 font.system 里的族名：{font}"
            );
        }
        if font["state"] == "system" {
            assert!(
                font.get("family").is_some(),
                "状态是 system 就要有 family：{font}"
            );
        }
    }
}

/// 字体面板问字体（《接口协议》6.10 `font.document`）：标准字体、嵌入的子集字体（简单字体的子集前缀 PDFium 不给，
/// 引擎从文件里补）、Type3、不可见的文字、没嵌入的中文字体、只能叠加内容的页、没有文字的页；返回的页和问的页一一对应、
/// 同一款只出一项、按名字排；只读，不进撤销记录。
#[tokio::test]
async fn document_fonts_are_listed_per_page_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let system = system_fonts(&mut engine).await;

    // 14 款标准字体：没嵌入，名字就是标准名，同名的合成一项，按名字的码点顺序排
    let doc_id = engine.open("text-standard14.pdf").await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(result["version"], 0, "{result}");
    assert_eq!(result["pages"].as_array().map(Vec::len), Some(1));
    assert_eq!(result["pages"][0]["pageId"], 0);
    assert_eq!(
        font_rows(&result["pages"][0]),
        expected_rows(&[
            ("Courier", "standard", 1),
            ("Helvetica", "standard", 2),
            ("Helvetica-Bold", "standard", 1),
            ("Symbol", "standard", 1),
            ("Times-BoldItalic", "standard", 1),
            ("Times-Roman", "standard", 1),
            ("ZapfDingbats", "standard", 1),
        ])
    );
    check_font_fields(&result["pages"][0], &system);

    // 嵌入的 TrueType 子集字体：名字去掉子集前缀（原文件里是 MAGSYN+MagSynthGeo），状态是 subset。简单字体的前缀 PDFium
    // 给的名字里没有，Type0 字体的有，两种都要认出来
    for name in [
        "text-truetype-embedded.pdf",
        "text-cid-truetype-identity.pdf",
    ] {
        let doc_id = engine.open(name).await;
        let result = document_fonts(&mut engine, doc_id, &[0]).await;
        assert_eq!(
            font_rows(&result["pages"][0]),
            expected_rows(&[("Helvetica", "standard", 1), ("MagSynthGeo", "subset", 2)]),
            "{name}"
        );
        check_font_fields(&result["pages"][0], &system);
    }

    // Type3：没有名字，算嵌入的；空名字排在最前面
    for name in ["text-type3.pdf", "text-type3-multistream.pdf"] {
        let doc_id = engine.open(name).await;
        let result = document_fonts(&mut engine, doc_id, &[0]).await;
        assert_eq!(
            font_rows(&result["pages"][0]),
            expected_rows(&[("", "embedded", 1), ("Helvetica", "standard", 1)]),
            "{name}"
        );
    }

    // 不可见的文字（渲染模式 3）和裁剪用的文字照样算
    let doc_id = engine.open("text-render-modes.pdf").await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(
        font_rows(&result["pages"][0]),
        expected_rows(&[("Helvetica-Bold", "standard", 5)])
    );

    // 没嵌入的中文字体：这台电脑上有就是 system（带 family），没有就是 missing
    let doc_id = engine.open("text-cid-cjk-nonembedded.pdf").await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    let rows = font_rows(&result["pages"][0]);
    assert_eq!(rows.len(), 2, "{result}");
    assert_eq!(rows[0], expected_rows(&[("Helvetica", "standard", 1)])[0]);
    assert_eq!((rows[1].0.as_str(), rows[1].2), ("STSong-Light", 4));
    assert!(
        ["system", "missing"].contains(&rows[1].1.as_str()),
        "{rows:?}"
    );
    check_font_fields(&result["pages"][0], &system);
    println!("STSong-Light 在这台电脑上是 {}", rows[1].1);

    // 只能叠加内容的页（改不了）也能问：查的是页面内容，不用重写页
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    let rows = font_rows(&result["pages"][0]);
    let names: Vec<(&str, u64)> = rows.iter().map(|(n, _, u)| (n.as_str(), *u)).collect();
    assert_eq!(
        names,
        [
            ("Courier", 4),
            ("Helvetica", 30),
            ("Helvetica-Bold", 3),
            ("STSong-Light", 1)
        ]
    );
    check_font_fields(&result["pages"][0], &system);

    // 没有文字的页：fonts 是空数组；几页一起问，回来的顺序和问的顺序一样（不按页码排）
    let doc_id = engine.open("struct-empty-pages.pdf").await;
    let result = document_fonts(&mut engine, doc_id, &[3, 0, 2, 1]).await;
    let ids: Vec<u64> = result["pages"]
        .as_array()
        .expect("pages")
        .iter()
        .map(|page| page["pageId"].as_u64().expect("pageId"))
        .collect();
    assert_eq!(ids, [3, 0, 2, 1]);
    for page in result["pages"].as_array().unwrap() {
        assert_eq!(page["fonts"], json!([]), "{page}");
    }
    let doc_id = engine.open("struct-page-rotate.pdf").await;
    let result = document_fonts(&mut engine, doc_id, &[2, 0, 1]).await;
    let ids: Vec<u64> = result["pages"]
        .as_array()
        .expect("pages")
        .iter()
        .map(|page| page["pageId"].as_u64().expect("pageId"))
        .collect();
    assert_eq!(ids, [2, 0, 1]);
    for page in result["pages"].as_array().unwrap() {
        assert_eq!(
            font_rows(page),
            expected_rows(&[("Helvetica", "standard", 1)]),
            "{page}"
        );
    }

    // 只读：版本没动，也没有什么可撤销的
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0);
    let nothing = engine
        .call_err(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(nothing["code"], ErrorCode::InvalidArgument.code());
}

/// `font.document` 的参数：1–100 页、不能重复、页要在文档里、文档要打开着、不认识的字段不收；出错时什么也没改。
#[tokio::test]
async fn document_fonts_refuse_bad_requests_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("font-doc-args");
    let path = dir.join("一百零一页.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": 200.0, "height": 300.0, "pages": 101 }),
        )
        .await;
    let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
    let invalid = ErrorCode::InvalidArgument.code();

    // 一次 100 页正好；空白页上没有文字
    let hundred: Vec<u64> = (0..100).collect();
    let result = document_fonts(&mut engine, doc_id, &hundred).await;
    let pages = result["pages"].as_array().expect("pages");
    assert_eq!(pages.len(), 100);
    assert!(pages.iter().all(|page| page["fonts"] == json!([])));

    let too_many: Vec<u64> = (0..101).collect();
    for (what, params) in [
        ("一页也没有", json!({ "docId": doc_id, "pageIds": [] })),
        ("101 页", json!({ "docId": doc_id, "pageIds": too_many })),
        ("页重复", json!({ "docId": doc_id, "pageIds": [4, 5, 4] })),
        ("页不存在", json!({ "docId": doc_id, "pageIds": [0, 101] })),
        (
            "文档不存在",
            json!({ "docId": doc_id + 100, "pageIds": [0] }),
        ),
        (
            "多给了 baseVersion",
            json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [0] }),
        ),
        ("没给 pageIds", json!({ "docId": doc_id })),
        ("pageIds 不是数组", json!({ "docId": doc_id, "pageIds": 0 })),
    ] {
        let error = engine.call_err(method::FONT_DOCUMENT, params).await;
        assert_eq!(error["code"], invalid, "{what}：{error}");
    }

    // 删掉的页不在文档里了：问它报错，问别的页不受影响；撤销之后又能问
    engine
        .edit(
            method::PAGE_DELETE,
            json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [7] }),
        )
        .await;
    let gone = engine
        .call_err(
            method::FONT_DOCUMENT,
            json!({ "docId": doc_id, "pageIds": [6, 7] }),
        )
        .await;
    assert_eq!(gone["code"], invalid, "{gone}");
    let result = document_fonts(&mut engine, doc_id, &[6, 8]).await;
    assert_eq!(result["version"], 1);
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let result = document_fonts(&mut engine, doc_id, &[7]).await;
    assert_eq!(result["pages"][0]["fonts"], json!([]));

    // 关掉的文档也问不了
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let closed = engine
        .call_err(
            method::FONT_DOCUMENT,
            json!({ "docId": doc_id, "pageIds": [0] }),
        )
        .await;
    assert_eq!(closed["code"], invalid, "{closed}");
    drop(engine);
}

/// 缓存跟着修改走：置入、改参数、撤销、重做之后，动过的页重新查，没动的页不受影响；插入空白页、删页、撤销删页之后
/// 页还是对得上；版本号是查的时候文档的版本。
#[tokio::test]
async fn document_fonts_follow_edits_undo_and_page_changes_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("color-devicergb.pdf").await;
    let original = expected_rows(&[("Helvetica", "standard", 2)]);
    let with_bold = expected_rows(&[
        ("Helvetica", "standard", 2),
        ("Helvetica-Bold", "standard", 1),
    ]);
    let all_plain = expected_rows(&[("Helvetica", "standard", 3)]);

    let first = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(first["version"], 0);
    assert_eq!(font_rows(&first["pages"][0]), original);
    // 第二次是缓存里的：结果一样
    assert_eq!(document_fonts(&mut engine, doc_id, &[0]).await, first);

    // 置入一个粗体文本组件：这一页多了 Helvetica-Bold
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "text",
                "params": { "content": "Label", "extra": { "bold": true } }, "at": [10, 50],
            }),
        )
        .await;
    let comp_id = placed["compId"].as_u64().expect("compId");
    engine.event(event::DOC_CHANGED).await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(result["version"], 1);
    assert_eq!(font_rows(&result["pages"][0]), with_bold);

    // 改成不是粗体：Helvetica-Bold 没了，Helvetica 多一个
    let (version, _) = engine
        .edit(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 1, "compId": comp_id, "params": { "extra": { "bold": false } } }),
        )
        .await;
    assert_eq!(version, 2);
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(result["version"], 2);
    assert_eq!(font_rows(&result["pages"][0]), all_plain);

    // 撤销：粗体回来；再撤销：回到原样。重做两次：又回去
    for (step, command, rows) in [
        ("撤销改参数", method::HISTORY_UNDO, &with_bold),
        ("撤销置入", method::HISTORY_UNDO, &original),
        ("重做置入", method::HISTORY_REDO, &with_bold),
        ("重做改参数", method::HISTORY_REDO, &all_plain),
    ] {
        let (version, _) = engine.edit(command, json!({ "docId": doc_id })).await;
        let result = document_fonts(&mut engine, doc_id, &[0]).await;
        assert_eq!(result["version"], version, "{step}");
        assert_eq!(font_rows(&result["pages"][0]), *rows, "{step}");
    }

    // 插入一页空白页（页编号 1）：新页没有文字，原来那页不受影响；删掉原来那页，问它报错，撤销之后又能问
    let (_, changed) = engine
        .edit(
            method::PAGE_INSERT,
            json!({ "docId": doc_id, "baseVersion": 6, "at": 1, "source": { "blank": { "width": 400, "height": 300 } } }),
        )
        .await;
    let new_page = changed["pages"][1]["pageId"].as_u64().expect("新页的编号");
    assert_eq!(new_page, 1);
    let result = document_fonts(&mut engine, doc_id, &[1, 0]).await;
    assert_eq!(result["pages"][0]["fonts"], json!([]));
    assert_eq!(font_rows(&result["pages"][1]), all_plain);
    engine
        .edit(
            method::PAGE_DELETE,
            json!({ "docId": doc_id, "baseVersion": 7, "pageIds": [0] }),
        )
        .await;
    let gone = engine
        .call_err(
            method::FONT_DOCUMENT,
            json!({ "docId": doc_id, "pageIds": [0] }),
        )
        .await;
    assert_eq!(gone["code"], ErrorCode::InvalidArgument.code(), "{gone}");
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(font_rows(&result["pages"][0]), all_plain);
}

/// 给一段原有的文字换字体（`edit.setTextFont`）：这一页多了换上去的字体（嵌入的子集，`family` 是它的族名），原来的字体少一个；
/// 撤销、重做之后跟着变。系统里没有带粗体的 Arial 就跳过。
#[tokio::test]
async fn document_fonts_follow_a_font_change_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let system = system_fonts(&mut engine).await;
    if !font_named(&system, "Arial").is_some_and(|f| f["bold"] == true) {
        println!("这台机器上没有带粗体的 Arial，跳过");
        return;
    }
    let doc_id = engine.open("color-devicergb.pdf").await;
    let text_id = engine
        .objects(doc_id)
        .await
        .iter()
        .find(|o| o["kind"] == "text")
        .and_then(|o| o["id"].as_u64())
        .expect("样本里有文字");
    let original = expected_rows(&[("Helvetica", "standard", 2)]);
    let before = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(font_rows(&before["pages"][0]), original);

    let (version, _) = engine
        .edit(
            method::EDIT_SET_TEXT_FONT,
            set_font_params(
                doc_id,
                0,
                text_id,
                json!({ "font": { "family": "Arial", "bold": true } }),
            ),
        )
        .await;
    let after = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(after["version"], version);
    let page = &after["pages"][0];
    check_font_fields(page, &system);
    let fonts = page["fonts"].as_array().expect("fonts");
    println!("换成 Arial 粗体之后：{fonts:?}");
    assert_eq!(fonts.len(), 2, "{page}");
    let arial = fonts
        .iter()
        .find(|f| f["name"].as_str().is_some_and(|n| n.contains("Arial")))
        .unwrap_or_else(|| panic!("换上去的字体在列表里：{page}"));
    assert!(
        ["embedded", "subset"].contains(&arial["state"].as_str().expect("state")),
        "{arial}"
    );
    assert_eq!(arial["family"], "Arial", "{arial}");
    assert_eq!(arial["uses"], 1);
    let helvetica = fonts
        .iter()
        .find(|f| f["name"] == "Helvetica")
        .expect("Helvetica");
    assert_eq!(
        (&helvetica["state"], &helvetica["uses"]),
        (&json!("standard"), &json!(1))
    );

    // 撤销：回到原样；重做：又是 Arial
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let undone = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(font_rows(&undone["pages"][0]), original);
    engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;
    let redone = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(redone["pages"], after["pages"]);
}

/// OCR 文字层是不可见的文字（Form XObject 里），照样算页面内容：写了文字层的页列出文字层用的那份嵌入的字体，撤销之后没有。
#[tokio::test]
async fn invisible_ocr_text_is_listed_in_document_fonts_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let system = system_fonts(&mut engine).await;
    let dir = TempDir::new("font-doc-ocr");
    let path = dir.join("扫描件.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": path, "width": 595.0, "height": 842.0 }),
        )
        .await;
    let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
    let line = |text: &str, top: f32| json!({ "text": text, "quad": [[60, top], [300, top], [300, top + 24.0], [60, top + 24.0]] });
    let none = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(none["pages"][0]["fonts"], json!([]));

    engine
        .edit(
            method::OCR_APPLY_LAYER,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "language": "mixed",
                "lines": [line("BILL OF LADING", 100.0), line("提单号 SHIPPER", 140.0)],
            }),
        )
        .await;
    let result = document_fonts(&mut engine, doc_id, &[0]).await;
    let page = &result["pages"][0];
    check_font_fields(page, &system);
    println!("OCR 文字层用到的字体：{}", page["fonts"]);
    let fonts = page["fonts"].as_array().expect("fonts");
    assert_eq!(fonts.len(), 1, "文字层共用一份子集字体：{page}");
    assert!(
        ["embedded", "subset"].contains(&fonts[0]["state"].as_str().expect("state")),
        "{page}"
    );
    assert!(fonts[0]["uses"].as_u64().is_some_and(|n| n >= 1), "{page}");

    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let undone = document_fonts(&mut engine, doc_id, &[0]).await;
    assert_eq!(undone["pages"][0]["fonts"], json!([]));
    drop(engine);
}

/// 一遍问完 `total` 页，一批 `batch` 页；返回用时和每一页的结果（按页码）。
async fn query_every_page(
    engine: &mut Engine,
    doc_id: u64,
    total: u64,
    batch: usize,
) -> (Duration, Vec<Value>) {
    let ids: Vec<u64> = (0..total).collect();
    let started = Instant::now();
    let mut pages = Vec::new();
    for chunk in ids.chunks(batch) {
        let result = document_fonts(engine, doc_id, chunk).await;
        pages.extend(result["pages"].as_array().expect("pages").iter().cloned());
    }
    (started.elapsed(), pages)
}

/// 五百页的文件（进仓标签批量生成出来的）：字体面板一批 20 页地问完整份文档。第一遍要一页一页查，第二遍全在缓存里，
/// 应当快得多；两遍结果一样，每一页都有字体。用时打出来（`cargo test -- --nocapture` 看）。
#[tokio::test]
async fn document_fonts_of_a_five_hundred_page_file_are_cached_after_the_first_pass() {
    const TOTAL: u64 = 500;
    let dir = TempDir::new("font-doc-perf");
    let mut engine = Engine::start(None).await;
    engine.hello().await;

    let template = dir.join("进仓标签.pdf");
    engine
        .call(
            method::DOC_CREATE_BUILTIN,
            json!({ "path": template, "id": "warehouse-receipt" }),
        )
        .await;
    let template_id = open_path(&mut engine, &template.to_string_lossy()).await;
    let source = dir.join("source.pdf");
    engine
        .call(
            method::BATCH_PREPARE,
            json!({ "docId": template_id, "path": source, "total": TOTAL, "start": 1, "step": 1 }),
        )
        .await;
    let output = dir.join("五百张.pdf");
    let (lines, success) = finish_job(start_job(&json!({
        "kind": "batchSerial", "source": source, "output": output,
        "total": TOTAL, "start": 1, "step": 1,
    })));
    assert!(success, "{lines:?}");
    let doc_id = open_path(&mut engine, &output.to_string_lossy()).await;

    let (first_time, first) = query_every_page(&mut engine, doc_id, TOTAL, 20).await;
    let (second_time, second) = query_every_page(&mut engine, doc_id, TOTAL, 20).await;
    println!(
        "font.document：{TOTAL} 页一批 20 页，第一遍 {first_time:.2?}，第二遍（缓存）{second_time:.2?}"
    );
    assert_eq!(first, second, "缓存的结果和第一遍查的一样");
    assert_eq!(first.len() as u64, TOTAL);
    let rows = font_rows(&first[0]);
    println!("第一页的字体：{}", first[0]["fonts"]);
    assert!(!rows.is_empty(), "标签上有字");
    for (page, result) in first.iter().enumerate() {
        assert_eq!(result["pageId"], page as u64);
        assert_eq!(font_rows(result), rows, "每一页的字体一样：第 {page} 页");
    }
    assert!(
        first_time < Duration::from_secs(60),
        "第一遍用了 {first_time:?}"
    );
    assert!(
        second_time < Duration::from_secs(10),
        "第二遍用了 {second_time:?}"
    );
    drop(engine);
}

// ---- 套打底图（方案 10.6）----

/// 底图预览图长边的上限，引擎和协议里的常量是同一个数。
#[test]
fn the_overlay_preview_limit_is_the_same_in_the_engine_and_the_protocol() {
    assert_eq!(
        magpdf_engine::overlay::MAX_PREVIEW_SIDE,
        magpdf_ipc::messages::OVERLAY_PREVIEW_MAX_SIDE
    );
}

/// 一页 420 × 595 pt 的“空白单据”：上面一块红的（y 500–560），下面一块蓝的（y 40–100）。
fn write_blank_form(dir: &std::path::Path) -> String {
    write_pages_pdf(
        dir,
        "单据.pdf",
        &[(
            "[0 0 420 595]",
            "1 0 0 rg 40 500 120 60 re f 0 0 1 rg 250 40 120 60 re f",
        )],
        None,
    )
}

/// 有几个颜色鲜的像素（底图上的红、蓝是；套打上去的东西是黑白的）。
fn colored_pixels(image: &image::RgbaImage) -> usize {
    image
        .pixels()
        .filter(|pixel| {
            let [r, g, b, _] = pixel.0;
            r.max(g).max(b) - r.min(g).min(b) > 96
        })
        .count()
}

/// 有几个深色像素。
fn dark_pixels(image: &image::RgbaImage) -> usize {
    image
        .pixels()
        .filter(|pixel| pixel.0[..3].iter().all(|&channel| channel < 100))
        .count()
}

/// 整页用 `render.region` 画出来（72 dpi）。
async fn page_picture(engine: &mut Engine, doc_id: u64) -> image::RgbaImage {
    let region = engine
        .call(
            method::RENDER_REGION,
            json!({ "docId": doc_id, "pageId": 0, "rect": [0, 0, 2000, 2000], "dpi": 72 }),
        )
        .await;
    preview_image(&region)
}

/// 看底图文件的一页（`overlay.basePage`），做成套打文档（`doc.createOverlay`，《接口协议》12.3）。打开做出来的
/// 文档：底图锁定、点不中，改它的命令都报 3003，版本号不变；扫描页判断算普通页；存成模板带着 `overlay`。
#[tokio::test]
async fn an_overlay_document_is_made_from_a_base_page_and_its_backdrop_is_locked() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("overlay-e2e");
    let source = write_blank_form(&dir);

    let page = engine
        .call(
            method::OVERLAY_BASE_PAGE,
            json!({ "path": source, "page": 0, "maxSide": 595 }),
        )
        .await;
    assert_eq!((&page["pageCount"], &page["page"]), (&json!(1), &json!(0)));
    assert_close(&page["pageWidth"], 420.0, "宽");
    assert_close(&page["pageHeight"], 595.0, "高");
    assert_eq!(
        (&page["sizeGuessed"], &page["width"], &page["height"]),
        (&json!(false), &json!(420), &json!(595))
    );
    let preview = preview_image(&page);
    assert_eq!(preview.dimensions(), (420, 595));
    // 红块在图的上面（y 35–95），蓝块在下面
    assert_eq!(region_rgb(&preview, 100, 65), [255, 0, 0]);
    assert_eq!(region_rgb(&preview, 310, 525), [0, 0, 255]);

    // 图片：一页，没有分辨率时长边按 297 mm
    let scan = dir.join("扫描.png");
    let png = STANDARD
        .decode(png_base64(200, 100, [255, 0, 0, 255]))
        .unwrap();
    std::fs::write(&scan, png).unwrap();
    let page = engine
        .call(
            method::OVERLAY_BASE_PAGE,
            json!({ "path": scan, "page": 0, "maxSide": 400 }),
        )
        .await;
    assert_eq!(
        (
            &page["pageCount"],
            &page["sizeGuessed"],
            &page["width"],
            &page["height"]
        ),
        (&json!(1), &json!(true), &json!(400), &json!(200))
    );
    assert_close(&page["pageWidth"], 297.0 * 72.0 / 25.4, "长边");

    let made = dir.join("套打.pdf");
    let created = engine
        .call(
            method::DOC_CREATE_OVERLAY,
            json!({
                "path": made, "source": source, "page": 0,
                "crop": [0, 0, 420, 595], "scale": 1,
            }),
        )
        .await;
    assert_eq!(created, Value::Null);
    let doc_id = open_path(&mut engine, &made.to_string_lossy()).await;
    let objects = engine.objects(doc_id).await;
    let [backdrop] = &objects[..] else {
        panic!("只有底图：{objects:?}");
    };
    assert_eq!(
        (
            &backdrop["kind"],
            &backdrop["backdrop"],
            &backdrop["locked"],
            &backdrop["pickable"]
        ),
        (&json!("form"), &json!(true), &json!(true), &json!(false))
    );
    let id = backdrop["id"].as_u64().unwrap();
    // 点在红块上：最上面可点的没有，全部列出时有底图
    for (mode, found) in [("top", 0), ("all", 1)] {
        let hits = engine
            .call(
                method::OBJ_HIT_TEST,
                json!({ "docId": doc_id, "pageId": 0, "point": [100.0, 530.0], "mode": mode }),
            )
            .await;
        assert_eq!(hits.as_array().unwrap().len(), found, "{mode}: {hits}");
    }
    let ids = json!([id]);
    for (name, params) in [
        (
            method::EDIT_TRANSFORM,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": ids, "matrix": [1, 0, 0, 1, 5, 0] }),
        ),
        (
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": ids, "withSeamGroup": true }),
        ),
        (
            method::EDIT_SET_STYLE,
            json!({
                "docId": doc_id, "baseVersion": 0, "ids": ids,
                "fill": { "space": "rgb", "components": [0, 0, 0] },
            }),
        ),
        (
            method::EDIT_Z_ORDER,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": ids, "op": "front" }),
        ),
        (
            method::EDIT_EXPLODE_FORM,
            json!({ "docId": doc_id, "baseVersion": 0, "id": id }),
        ),
        (
            method::EDIT_CROP_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 0, "id": id, "rect": [0, 0, 0.5, 0.5] }),
        ),
        (
            method::EDIT_REPLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 0, "id": id,
                "name": "新图.png", "data": png_base64(4, 4, [0, 0, 0, 255]),
            }),
        ),
    ] {
        let refused = engine.call_err(name, params).await;
        assert_eq!(
            refused["code"],
            ErrorCode::ObjectLocked.code(),
            "{name}: {refused}"
        );
        assert_eq!(refused["message"], "底图是锁定的，不能修改", "{name}");
    }
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0, "{snapshot}");
    let kinds = engine
        .call(
            method::OCR_PAGE_KINDS,
            json!({ "docId": doc_id, "pageIds": [0] }),
        )
        .await;
    assert_eq!(kinds["pages"], json!([{ "pageId": 0, "kind": "regular" }]));

    // 放一个组件（版本号还是 0 起），存盘重开，底图还是底图
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": {}, "at": [60, 420],
            }),
        )
        .await;
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    let template = dir.join("模板.pdf");
    let exported = engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": doc_id, "path": template }),
        )
        .await;
    assert_eq!(exported["overlay"], true, "{exported}");
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let doc_id = open_path(&mut engine, &template.to_string_lossy()).await;
    let objects = engine.objects(doc_id).await;
    assert_eq!(objects.len(), 2, "{objects:?}");
    assert_eq!(objects[0]["backdrop"], true);
    assert_eq!(objects[0]["locked"], true);
    assert!(objects[1].get("backdrop").is_none());
    assert_eq!(objects[1]["locked"], false);

    // 普通文档存成模板不带 overlay
    let plain = open_path(&mut engine, &source).await;
    let exported = engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": plain, "path": dir.join("普通模板.pdf") }),
        )
        .await;
    assert_eq!(exported["overlay"], false, "{exported}");
    drop(engine);
}

/// 两个底图方法的各种报错：错误码和给用户看的话；做不成时不写文件。
#[tokio::test]
async fn overlay_methods_say_why_a_base_file_or_a_cut_is_refused() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("overlay-bad-e2e");
    let form = write_blank_form(&dir);
    let text = dir.join("说明.pdf");
    std::fs::write(&text, "这不是 PDF").unwrap();
    let broken = dir.join("坏的.pdf");
    std::fs::write(&broken, "%PDF-1.7\n什么也没有").unwrap();
    // 打开密码：O、U 乱填，空密码过不去
    let locked = dir.join("加密.pdf");
    let zeros = "0".repeat(64);
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] >>".to_owned(),
        format!("<< /Filter /Standard /V 1 /R 2 /O <{zeros}> /U <{zeros}> /P -4 >>"),
    ];
    let mut bytes = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let id = "<00112233445566778899AABBCCDDEEFF>";
    bytes.extend_from_slice(
        format!("trailer\n<< /Size 5 /Root 1 0 R /Encrypt 4 0 R /ID [{id} {id}] >>\nstartxref\n{xref}\n%%EOF\n")
            .as_bytes(),
    );
    std::fs::write(&locked, bytes).unwrap();

    let base_page = |path: &std::path::Path, page: u32, max_side: u32| json!({ "path": path, "page": page, "maxSide": max_side });
    let form_path = PathBuf::from(&form);
    for (params, code, message) in [
        (
            base_page(&dir.join("没有.pdf"), 0, 100),
            ErrorCode::FileNotFound,
            "底图文件不存在",
        ),
        (
            base_page(&text, 0, 100),
            ErrorCode::Unsupported,
            "底图要选 PDF、JPEG 或 PNG 文件",
        ),
        (
            base_page(&broken, 0, 100),
            ErrorCode::FileDamaged,
            "底图文件坏了，打不开",
        ),
        (
            base_page(&locked, 0, 100),
            ErrorCode::PasswordRequired,
            "这份 PDF 设了打开密码，不能当底图",
        ),
        (
            base_page(&form_path, 1, 100),
            ErrorCode::InvalidArgument,
            "底图没有第 2 页，一共 1 页",
        ),
        (
            base_page(&form_path, 0, 0),
            ErrorCode::InvalidArgument,
            "预览图长边要在 1–4000 像素之间",
        ),
        (
            base_page(&form_path, 0, 4001),
            ErrorCode::InvalidArgument,
            "预览图长边要在 1–4000 像素之间",
        ),
    ] {
        let refused = engine
            .call_err(method::OVERLAY_BASE_PAGE, params.clone())
            .await;
        assert_eq!(refused["code"], code.code(), "{params}: {refused}");
        assert_eq!(refused["message"], message, "{params}");
    }

    let made = dir.join("套打.pdf");
    let cut = |source: &std::path::Path, crop: [f64; 4], scale: f64| json!({ "path": made, "source": source, "page": 0, "crop": crop, "scale": scale });
    for (params, code) in [
        (
            cut(&dir.join("没有.pdf"), [0.0, 0.0, 100.0, 100.0], 1.0),
            ErrorCode::FileNotFound,
        ),
        (
            cut(&text, [0.0, 0.0, 100.0, 100.0], 1.0),
            ErrorCode::Unsupported,
        ),
        (
            cut(&locked, [0.0, 0.0, 100.0, 100.0], 1.0),
            ErrorCode::PasswordRequired,
        ),
        (
            cut(&form_path, [0.0, 0.0, 421.0, 595.0], 1.0),
            ErrorCode::InvalidArgument,
        ),
        (
            cut(&form_path, [0.0, 0.0, 420.0, 595.0], 5.5),
            ErrorCode::InvalidArgument,
        ),
        (
            cut(&form_path, [0.0, 0.0, 20.0, 595.0], 1.0),
            ErrorCode::InvalidArgument,
        ),
    ] {
        let refused = engine
            .call_err(method::DOC_CREATE_OVERLAY, params.clone())
            .await;
        assert_eq!(refused["code"], code.code(), "{params}: {refused}");
        assert!(!made.exists(), "做不成时不写文件：{params}");
    }
    drop(engine);
}

/// 套打文档打印出来没有底图：打印预览、打印前的条码检查、任务进程打印（矢量和按图片两条路）都一样。
#[tokio::test]
async fn printing_an_overlay_document_leaves_the_backdrop_out() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("overlay-print-e2e");
    // 底图上除了红、蓝两块，还有一个条码
    let source = write_blank_form(&dir);
    let source_id = open_path(&mut engine, &source).await;
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": source_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "ON-THE-FORM" }, "at": [60, 200],
            }),
        )
        .await;
    engine
        .call(method::DOC_SAVE, json!({ "docId": source_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    let barcodes = |checked: &Value| -> Vec<String> {
        checked["barcodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|barcode| barcode["text"].as_str().unwrap().to_owned())
            .collect()
    };
    let checked = engine
        .call(method::PRINT_CHECK, check_params(source_id))
        .await;
    assert_eq!(
        barcodes(&checked),
        ["ON-THE-FORM"],
        "前提：底图文件上的条码读得到"
    );

    let made = dir.join("套打.pdf");
    engine
        .call(
            method::DOC_CREATE_OVERLAY,
            json!({
                "path": made, "source": source, "page": 0,
                "crop": [0, 0, 420, 595], "scale": 1,
            }),
        )
        .await;
    let doc_id = open_path(&mut engine, &made.to_string_lossy()).await;
    engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0,
                "type": "code128", "params": { "content": "FILLED-IN" }, "at": [60, 420],
            }),
        )
        .await;
    let checked = engine.call(method::PRINT_CHECK, check_params(doc_id)).await;
    assert_eq!(
        barcodes(&checked),
        ["FILLED-IN"],
        "底图上的条码打不出来，不算"
    );
    let screen = page_picture(&mut engine, doc_id).await;
    assert!(colored_pixels(&screen) > 1000, "前提：屏幕上看得见底图");
    let preview = engine
        .call(method::PRINT_PREVIEW, preview_params(doc_id))
        .await;
    let preview = preview_image(&preview);
    assert_eq!(colored_pixels(&preview), 0, "打印预览里没有底图");
    assert!(dark_pixels(&preview) > 100);

    let Some(_printing) = print_to_pdf().await else {
        drop(engine);
        return;
    };
    // 和主进程一样：用 page.extract 写一份要打的快照，任务进程打印它
    let snapshot = dir.join("快照.pdf");
    engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [0], "path": snapshot }),
        )
        .await;
    for (name, as_image, printed_source) in [
        ("矢量.pdf", false, &snapshot),
        ("图片.pdf", true, &snapshot),
        // 前提：同样的打法打原来的单据，红蓝两块打得出来
        ("原单据.pdf", false, &PathBuf::from(&source)),
    ] {
        let mut settings = print_settings(PRINT_TO_PDF);
        settings["asImage"] = json!(as_image);
        let output = dir.join(name);
        let (lines, success) = finish_job(start_job(&json!({
            "kind": "print", "source": printed_source, "settings": settings, "output": output,
        })));
        assert!(success, "{name}: {lines:?}");
        let printed = wait_for_printed_pdf(&mut engine, &output, 1).await;
        let picture = page_picture(&mut engine, printed).await;
        if printed_source == &snapshot {
            assert_eq!(colored_pixels(&picture), 0, "{name}：打出来没有底图");
        } else {
            assert!(colored_pixels(&picture) > 1000, "{name}：前提");
        }
        assert!(dark_pixels(&picture) > 100, "{name}：条码打出来了");
    }
    drop(engine);
}

// ---- 套打字段：有框的文本、字段名、填写顺序（《接口协议》6.7、12.3）----

/// 字段名最长、一次最多排几个，引擎和协议里的常量是同一个数。
#[test]
fn the_field_limits_are_the_same_in_the_engine_and_the_protocol() {
    assert_eq!(
        magpdf_engine::edit::FIELD_NAME_MAX_CHARS,
        magpdf_ipc::messages::FIELD_NAME_MAX_CHARS
    );
    assert_eq!(
        magpdf_engine::edit::TAB_ORDER_MAX,
        magpdf_ipc::messages::TAB_ORDER_MAX
    );
}

/// 置入一个组件，收下随后的 `doc.changed`，返回编号。
async fn place(
    engine: &mut Engine,
    doc_id: u64,
    version: u64,
    page: u64,
    kind: &str,
    params: Value,
    at: [f64; 2],
) -> u64 {
    let placed = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": version, "pageId": page,
                "type": kind, "params": params, "at": at,
            }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;
    assert_eq!(placed["version"], version + 1, "{placed}");
    placed["compId"].as_u64().unwrap()
}

async fn history_labels(engine: &mut Engine, doc_id: u64) -> Vec<String> {
    let list = engine
        .call(method::HISTORY_LIST, json!({ "docId": doc_id }))
        .await;
    list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["label"].as_str().unwrap().to_owned())
        .collect()
}

fn assert_bbox(object: &Value, expected: [f64; 4]) {
    let actual = bbox(object);
    assert!(
        actual
            .iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 0.01),
        "{actual:?} 应该是 {expected:?}：{object}"
    );
}

/// 有框的文本带着 `box`，包围盒是框；`comp.update` 参数没变时什么也不做，`at` 同时挪锚点；`comp.setField`、
/// `comp.setTabOrder` 改标记内容、能撤销、存盘重开还在。
#[tokio::test]
async fn boxed_text_field_names_and_tab_order_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("field-e2e");
    let doc_id = open_blank(&mut engine, &dir, "字段.pdf", (300.0, 200.0), 2).await;

    let boxed = json!({
        "content": "",
        "size": 12,
        "extra": { "boxWidth": 120, "boxHeight": 30, "overflow": "shrink", "minSize": 6 },
    });
    let text = place(&mut engine, doc_id, 0, 0, "text", boxed, [20.0, 180.0]).await;
    let date = place(&mut engine, doc_id, 1, 0, "date", json!({}), [20.0, 100.0]).await;
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    let listed = by_id(&objects, text);
    assert_bbox(listed, [20.0, 150.0, 140.0, 180.0]);
    assert_eq!(
        listed["comp"]["box"],
        json!({ "size": 12.0, "overflow": false, "scale": 1.0 }),
        "{listed}"
    );
    assert_eq!(listed["comp"]["params"]["extra"]["boxWidth"], 120.0);
    assert!(listed["comp"].get("field").is_none(), "{listed}");
    assert!(by_id(&objects, date)["comp"].get("box").is_none());
    let hits = engine
        .call(
            method::OBJ_HIT_TEST,
            json!({ "docId": doc_id, "pageId": 0, "point": [100.0, 165.0], "mode": "top" }),
        )
        .await;
    assert_eq!(hits[0]["id"], text, "空格子点得中：{hits}");

    // 参数和现在一样：版本号不变，没有历史记录
    let same = engine
        .call(
            method::COMP_UPDATE,
            json!({ "docId": doc_id, "baseVersion": 2, "compId": text, "params": {} }),
        )
        .await;
    assert_eq!(same["version"], 2, "{same}");
    assert_eq!(history_labels(&mut engine, doc_id).await.len(), 2);
    // 改内容，同时挪锚点，算一步
    let (version, changed) = engine
        .edit(
            method::COMP_UPDATE,
            json!({
                "docId": doc_id, "baseVersion": 2, "compId": text,
                "params": { "content": "A LONG CONSIGNEE NAME THAT DOES NOT FIT IN ONE LINE" },
                "at": [30, 190],
            }),
        )
        .await;
    assert_eq!(version, 3, "{changed}");
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    let listed = by_id(&objects, text);
    assert_bbox(listed, [30.0, 160.0, 150.0, 190.0]);
    assert!(
        listed["comp"]["box"]["size"].as_f64().unwrap() < 12.0,
        "缩小了：{listed}"
    );
    assert_eq!(listed["comp"]["params"]["size"], 12.0);

    let (version, _) = engine
        .edit(
            method::COMP_SET_FIELD,
            json!({ "docId": doc_id, "baseVersion": 3, "compId": text, "name": " 收货人 " }),
        )
        .await;
    assert_eq!(version, 4);
    let (version, _) = engine
        .edit(
            method::COMP_SET_TAB_ORDER,
            json!({ "docId": doc_id, "baseVersion": 4, "pageId": 0, "compIds": [date, text] }),
        )
        .await;
    assert_eq!(version, 5);
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    assert_eq!(
        by_id(&objects, text)["comp"]["field"],
        json!({ "name": "收货人", "tab": 2 })
    );
    assert_eq!(by_id(&objects, date)["comp"]["field"], json!({ "tab": 1 }));
    assert_eq!(
        history_labels(&mut engine, doc_id).await,
        [
            "置入文本",
            "置入日期",
            "改文本参数",
            "改字段名称",
            "设置填写顺序"
        ]
    );
    // 一样的名字、一样的顺序：不记
    for (method, params) in [
        (
            method::COMP_SET_FIELD,
            json!({ "docId": doc_id, "baseVersion": 5, "compId": text, "name": "收货人" }),
        ),
        (
            method::COMP_SET_TAB_ORDER,
            json!({ "docId": doc_id, "baseVersion": 5, "pageId": 0, "compIds": [date, text] }),
        ),
    ] {
        let result = engine.call(method, params).await;
        assert_eq!(result["version"], 5, "{method}: {result}");
    }

    // 出错时文档不变
    let serial = place(
        &mut engine,
        doc_id,
        5,
        1,
        "serial",
        json!({}),
        [20.0, 180.0],
    )
    .await;
    for (method, params, code) in [
        (
            method::COMP_SET_FIELD,
            json!({ "docId": doc_id, "baseVersion": 6, "compId": serial, "name": "x" }),
            ErrorCode::InvalidArgument,
        ),
        (
            method::COMP_SET_FIELD,
            json!({ "docId": doc_id, "baseVersion": 6, "compId": 999_999, "name": "x" }),
            ErrorCode::ObjectNotFound,
        ),
        (
            method::COMP_SET_FIELD,
            json!({ "docId": doc_id, "baseVersion": 6, "compId": text, "name": "长".repeat(41) }),
            ErrorCode::InvalidArgument,
        ),
        (
            method::COMP_SET_FIELD,
            json!({ "docId": doc_id, "baseVersion": 3, "compId": text, "name": "x" }),
            ErrorCode::VersionConflict,
        ),
        (
            method::COMP_SET_TAB_ORDER,
            json!({ "docId": doc_id, "baseVersion": 6, "pageId": 0, "compIds": [text, text] }),
            ErrorCode::InvalidArgument,
        ),
        (
            method::COMP_SET_TAB_ORDER,
            json!({ "docId": doc_id, "baseVersion": 6, "pageId": 0, "compIds": [serial] }),
            ErrorCode::InvalidArgument,
        ),
        (
            method::COMP_SET_TAB_ORDER,
            json!({ "docId": doc_id, "baseVersion": 6, "pageId": 9, "compIds": [text] }),
            ErrorCode::InvalidArgument,
        ),
        (
            method::COMP_SET_TAB_ORDER,
            json!({ "docId": doc_id, "baseVersion": 6, "pageId": 0, "compIds": [] }),
            ErrorCode::InvalidArgument,
        ),
    ] {
        let error = engine.call_err(method, params.clone()).await;
        assert_eq!(error["code"], code.code(), "{method} {params}: {error}");
    }
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    assert_eq!(
        by_id(&objects, text)["comp"]["field"],
        json!({ "name": "收货人", "tab": 2 })
    );

    // 撤销两步：名字和编号都回去
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    assert_eq!(
        by_id(&objects, text)["comp"]["field"],
        json!({ "name": "收货人" }),
        "撤销了置入序号和设置填写顺序"
    );
    engine
        .edit(method::HISTORY_REDO, json!({ "docId": doc_id }))
        .await;

    // 存盘、关掉、重开
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    engine
        .call(method::DOC_CLOSE, json!({ "docId": doc_id }))
        .await;
    let doc_id = open_path(&mut engine, &dir.join("字段.pdf").to_string_lossy()).await;
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    assert_eq!(objects.len(), 2);
    assert_eq!(
        objects[0]["comp"]["field"],
        json!({ "name": "收货人", "tab": 2 })
    );
    assert_bbox(&objects[0], [30.0, 160.0, 150.0, 190.0]);
    assert!(objects[0]["comp"]["box"]["size"].as_f64().unwrap() < 12.0);
    assert_eq!(objects[1]["comp"]["field"], json!({ "tab": 1 }));

    drop(engine);
}

/// 打印校准页（《接口协议》12.3 `print.calibration`）：按给的纸张大小写出一页 PDF；纸太小、偏移超范围报参数
/// 不合法，说明直接写给用户，不写文件。
#[tokio::test]
async fn a_calibration_page_is_written_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("calibration-e2e");
    let path = dir.join("校准页.pdf");
    let (width, height) = (mm_to_pt(100.0), mm_to_pt(150.0));
    let request = |path: &std::path::Path, paper: [f64; 2], offset: [f64; 2]| {
        json!({
            "path": path,
            "paper": paper,
            "printer": "标签机",
            "paperName": null,
            "offsetMm": offset,
        })
    };
    engine
        .call(
            method::PRINT_CALIBRATION,
            request(&path, [width, height], [1.5, -2.0]),
        )
        .await;
    let doc_id = open_path(&mut engine, &path.to_string_lossy()).await;
    let sizes = page_sizes(&mut engine, doc_id).await;
    assert_eq!(sizes.len(), 1);
    assert!((sizes[0].0 - width).abs() < 0.01 && (sizes[0].1 - height).abs() < 0.01);

    let refused_path = dir.join("太小.pdf");
    for (paper, offset, said) in [
        ([mm_to_pt(50.0), height], [0.0, 0.0], "60 mm"),
        ([width, height], [0.0, 101.0], "偏移"),
    ] {
        let error = engine
            .call_err(
                method::PRINT_CALIBRATION,
                request(&refused_path, paper, offset),
            )
            .await;
        assert_eq!(error["code"], ErrorCode::InvalidArgument.code(), "{error}");
        assert!(error["message"].as_str().unwrap().contains(said), "{error}");
        assert!(!refused_path.exists());
    }

    drop(engine);
}

// ---- 界面上隐藏着的对象不打印（《接口协议》12.3）----

/// A4 的宽、高（pt）。
const A4: [f64; 2] = [595.28, 841.89];

/// 两页 A4：第一页从下到上是黑块、红块、左边 5 mm 不可打印边里的蓝块，第二页一个黑块。
fn hidden_sample(dir: &std::path::Path) -> String {
    write_pages_pdf(
        dir,
        "隐藏.pdf",
        &[
            (
                "[0 0 595.28 841.89]",
                "0 g 100 700 100 50 re f 1 0 0 rg 300 700 100 50 re f 0 0 1 rg 2 400 10 10 re f",
            ),
            ("[0 0 595.28 841.89]", "0 g 100 700 100 50 re f"),
        ],
        None,
    )
}

/// 一页上对象的编号，从下到上。
async fn ids_of_page(engine: &mut Engine, doc_id: u64, page: u64) -> Vec<u64> {
    objects_of_page(engine, doc_id, page)
        .await
        .iter()
        .map(|object| object["id"].as_u64().unwrap())
        .collect()
}

/// `print.check` 结果里读到的条码内容，按结果里的顺序（从上到下、从左到右）。
fn barcode_texts(checked: &Value) -> Vec<&str> {
    checked["barcodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|barcode| barcode["text"].as_str().unwrap())
        .collect()
}

/// 参数里加上 `hidden`。
fn hiding(mut params: Value, ids: &[u64]) -> Value {
    params["hidden"] = json!(ids);
    params
}

/// 整页的图（页宽高 `page`，pt）上，页面坐标 `area`（左、下、右、上，y 向上）这一块里有几个深色像素。
fn dark_pixels_in(image: &image::RgbaImage, page: [f64; 2], area: [f64; 4]) -> usize {
    let scale = f64::from(image.width()) / page[0];
    let [left, bottom, right, top] = area;
    let columns = (left * scale) as u32..((right * scale).ceil() as u32).min(image.width());
    let rows = ((page[1] - top) * scale) as u32
        ..(((page[1] - bottom) * scale).ceil() as u32).min(image.height());
    rows.flat_map(|y| columns.clone().map(move |x| (x, y)))
        .filter(|&(x, y)| {
            image.get_pixel(x, y).0[..3]
                .iter()
                .all(|&channel| channel < 100)
        })
        .count()
}

/// 第 `page` 页用 `render.region` 画出来（72 dpi）。
async fn picture_of_page(engine: &mut Engine, doc_id: u64, page: u64) -> image::RgbaImage {
    let region = engine
        .call(
            method::RENDER_REGION,
            json!({ "docId": doc_id, "pageId": page, "rect": [0, 0, 2000, 2000], "dpi": 72 }),
        )
        .await;
    preview_image(&region)
}

/// 打印预览、打印前的条码检查带着 `hidden`：藏起来的对象不画、藏起来的条码不算、“有内容打不出来”也不看它；别的页的、
/// 对不上的编号不算。只是看：文档版本和保真结论不变，屏幕上的瓦片和原来一样。
#[tokio::test]
async fn print_preview_and_check_leave_out_hidden_objects() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("hidden-e2e");
    let doc_id = open_path(&mut engine, &hidden_sample(&dir)).await;
    let shown_code = place(
        &mut engine,
        doc_id,
        0,
        0,
        "code128",
        json!({ "content": "SHOWN-1" }),
        [100.0, 560.0],
    )
    .await;
    let hidden_code = place(
        &mut engine,
        doc_id,
        1,
        0,
        "code128",
        json!({ "content": "HIDDEN-1" }),
        [100.0, 460.0],
    )
    .await;
    let objects = objects_of_page(&mut engine, doc_id, 0).await;
    let ids = ids_of_page(&mut engine, doc_id, 0).await;
    let [black, red, margin, first_code, second_code] = ids[..] else {
        panic!("{objects:?}");
    };
    assert_eq!([first_code, second_code], [shown_code, hidden_code]);
    let (shown_box, hidden_box) = (bbox(&objects[3]), bbox(&objects[4]));
    let other_page = ids_of_page(&mut engine, doc_id, 1).await[0];

    // 屏幕上先画出来，记下样子和保真结论
    let region = shm::open(&engine.session).unwrap();
    let tile = page_tile(&mut engine, &region, doc_id).await;
    let fidelity = engine.fidelity_of_first_page(doc_id).await;

    let checked = engine.call(method::PRINT_CHECK, check_params(doc_id)).await;
    assert_eq!(barcode_texts(&checked), ["SHOWN-1", "HIDDEN-1"]);
    let preview = engine
        .call(method::PRINT_PREVIEW, preview_params(doc_id))
        .await;
    assert_eq!(preview["clipped"], true, "蓝块在不可打印边里");
    let picture = preview_image(&preview);
    let black_at = |image: &image::RgbaImage| preview_rgb(image, A4[0], 150.0, A4[1] - 725.0);
    let red_at = |image: &image::RgbaImage| preview_rgb(image, A4[0], 350.0, A4[1] - 725.0);
    assert_rgb_near(black_at(&picture), [0, 0, 0], "黑块");
    assert_rgb_near(red_at(&picture), [255, 0, 0], "红块");
    assert!(dark_pixels_in(&picture, A4, hidden_box) > 20, "前提");

    // 红块、蓝块、一个条码藏起来；别的页的和对不上的编号一起给，不算
    let hidden = [red, margin, hidden_code, other_page, 999_999];
    let checked = engine
        .call(method::PRINT_CHECK, hiding(check_params(doc_id), &hidden))
        .await;
    assert_eq!(barcode_texts(&checked), ["SHOWN-1"]);
    let without = engine
        .call(
            method::PRINT_PREVIEW,
            hiding(preview_params(doc_id), &hidden),
        )
        .await;
    assert_eq!(without["clipped"], false, "伸到边里的那块藏起来了");
    assert_eq!(without["placement"], preview["placement"]);
    let picture = preview_image(&without);
    assert_rgb_near(black_at(&picture), [0, 0, 0], "黑块照画");
    assert_rgb_near(red_at(&picture), [255, 255, 255], "红块藏起来了");
    assert_eq!(
        dark_pixels_in(&picture, A4, hidden_box),
        0,
        "藏起来的条码不画"
    );
    assert!(dark_pixels_in(&picture, A4, shown_box) > 20);

    // 这一页上没有要藏的：和不带 hidden 一样
    let same = engine
        .call(
            method::PRINT_PREVIEW,
            hiding(preview_params(doc_id), &[other_page, 999_999]),
        )
        .await;
    assert!(same["png"] == preview["png"]);
    // 第二页只看第二页自己的对象
    let mut second = preview_params(doc_id);
    second["pageId"] = json!(1);
    let whole = engine.call(method::PRINT_PREVIEW, second.clone()).await;
    let same = engine
        .call(
            method::PRINT_PREVIEW,
            hiding(second.clone(), &[black, red, hidden_code]),
        )
        .await;
    assert!(same["png"] == whole["png"]);
    let blank = engine
        .call(method::PRINT_PREVIEW, hiding(second, &[other_page]))
        .await;
    assert_eq!(dark_pixels(&preview_image(&blank)), 0);

    // 只是看：不算修改，屏幕上、不带 hidden 的预览和检查都和原来一样
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 2, "{snapshot}");
    assert_eq!(snapshot["pages"][0]["fidelity"], fidelity, "{snapshot}");
    assert!(page_tile(&mut engine, &region, doc_id).await == tile);
    let checked = engine.call(method::PRINT_CHECK, check_params(doc_id)).await;
    assert_eq!(barcode_texts(&checked), ["SHOWN-1", "HIDDEN-1"]);
    let again = engine
        .call(method::PRINT_PREVIEW, preview_params(doc_id))
        .await;
    assert!(again["png"] == preview["png"]);
    drop(engine);
}

/// 内容组整组藏起来，里面的都不打。套打文档的底图本来就不打，连底图一起藏也一样；藏起填上去的东西就什么都不打。
#[tokio::test]
async fn hidden_content_groups_and_overlay_documents_are_not_previewed() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("hidden-group-e2e");

    // 内容组（100×100 的黑块，里面一个红块）放在 (10, 10)，组外另有一个黑块
    let source = write_form_pdf(
        &dir,
        "内容组.pdf",
        "q 1 0 0 1 10 10 cm /Fm1 Do Q 0 g 150 150 40 40 re f",
        "0 g 0 0 100 100 re f 1 0 0 rg 20 20 30 30 re f",
    );
    let doc_id = open_path(&mut engine, &source).await;
    let objects = engine.objects(doc_id).await;
    assert_eq!(objects[0]["kind"], "form", "{objects:?}");
    let group = objects[0]["id"].as_u64().unwrap();
    let page = [200.0, 200.0];
    let mut params = preview_params(doc_id);
    params["paper"] = json!(page);
    params["printable"] = json!([0, 0, 200, 200]);
    params["width"] = json!(200);
    let whole = engine.call(method::PRINT_PREVIEW, params.clone()).await;
    let whole = preview_image(&whole);
    assert_rgb_near(
        preview_rgb(&whole, 200.0, 35.0, 165.0),
        [255, 0, 0],
        "组里的红块",
    );
    let without = engine
        .call(method::PRINT_PREVIEW, hiding(params, &[group]))
        .await;
    let without = preview_image(&without);
    assert_eq!(
        dark_pixels_in(&without, page, [10.0, 10.0, 110.0, 110.0]),
        0
    );
    assert_rgb_near(
        preview_rgb(&without, 200.0, 35.0, 165.0),
        [255, 255, 255],
        "整组不画",
    );
    assert_rgb_near(
        preview_rgb(&without, 200.0, 170.0, 30.0),
        [0, 0, 0],
        "组外的照画",
    );

    let form = write_blank_form(&dir);
    let made = dir.join("套打.pdf");
    engine
        .call(
            method::DOC_CREATE_OVERLAY,
            json!({
                "path": made, "source": form, "page": 0,
                "crop": [0, 0, 420, 595], "scale": 1,
            }),
        )
        .await;
    let overlay = open_path(&mut engine, &made.to_string_lossy()).await;
    place(
        &mut engine,
        overlay,
        0,
        0,
        "code128",
        json!({ "content": "FILLED-IN" }),
        [60.0, 420.0],
    )
    .await;
    let ids = ids_of_page(&mut engine, overlay, 0).await;
    assert_eq!(ids.len(), 2, "底图和填上去的条码");
    let checked = engine
        .call(
            method::PRINT_CHECK,
            hiding(check_params(overlay), &ids[..1]),
        )
        .await;
    assert_eq!(barcode_texts(&checked), ["FILLED-IN"]);
    let checked = engine
        .call(method::PRINT_CHECK, hiding(check_params(overlay), &ids))
        .await;
    assert!(barcode_texts(&checked).is_empty(), "{checked}");
    let preview = engine
        .call(method::PRINT_PREVIEW, hiding(preview_params(overlay), &ids))
        .await;
    let preview = preview_image(&preview);
    assert_eq!((colored_pixels(&preview), dark_pixels(&preview)), (0, 0));
    drop(engine);
}

/// `page.extract` 带着 `hidden`：写出来的还是全部内容，另外按写出来的每一页说藏着的对象在页内排第几（从下到上，
/// 从 0 起）。不改文档。
#[tokio::test]
async fn page_extract_reports_where_the_hidden_objects_are() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("hidden-extract-e2e");
    let doc_id = open_path(&mut engine, &hidden_sample(&dir)).await;
    let [black, red, margin] = ids_of_page(&mut engine, doc_id, 0).await[..] else {
        panic!("第一页应该有三个对象");
    };
    let other = ids_of_page(&mut engine, doc_id, 1).await[0];
    let target = dir.join("快照.pdf");
    let request = |pages: &[u64], hidden: &[u64]| {
        hiding(
            json!({ "docId": doc_id, "pageIds": pages, "path": target }),
            hidden,
        )
    };

    // 和写出来的页一一对应：页按给的先后，重复的页每一份都说
    let result = engine
        .call(
            method::PAGE_EXTRACT,
            request(&[1, 0, 0], &[margin, other, red, 999_999]),
        )
        .await;
    assert_eq!(result["hidden"], json!([[0], [1, 2], [1, 2]]), "{result}");
    let extracted = open_path(&mut engine, &target.to_string_lossy()).await;
    assert_eq!(
        ids_of_page(&mut engine, extracted, 1).await.len(),
        3,
        "藏起来的也写进文件"
    );
    engine
        .call(method::DOC_CLOSE, json!({ "docId": extracted }))
        .await;

    // 没给、或者一个也对不上：结果里没有这一项
    for hidden in [&[][..], &[999_999]] {
        let result = engine
            .call(method::PAGE_EXTRACT, request(&[0, 1], hidden))
            .await;
        assert!(result.get("hidden").is_none(), "{result}");
    }

    // 删掉的对象不算，后面的序号跟着往前挪；撤销回来又算
    let (version, _) = engine
        .edit(
            method::EDIT_DELETE,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [black] }),
        )
        .await;
    let result = engine
        .call(method::PAGE_EXTRACT, request(&[0], &[black, margin]))
        .await;
    assert_eq!(result["hidden"], json!([[1]]), "{result}");
    engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    let result = engine
        .call(method::PAGE_EXTRACT, request(&[0], &[black, margin]))
        .await;
    assert_eq!(result["hidden"], json!([[0, 2]]), "{result}");
    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], version + 1, "提取页面不改文档");
    drop(engine);
}

/// 任务进程打印跳过 `hidden` 里的对象：矢量、作为图像、标签模式、自己重复份数都一样，内容组整组跳过。和主进程一样，
/// 序号来自 `page.extract`，打的是它写出来的快照。序号对不上时整个任务不做。
#[tokio::test]
async fn print_job_leaves_hidden_objects_out() {
    let Some(_printing) = print_to_pdf().await else {
        return;
    };
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("hidden-print-e2e");
    let doc_id = open_path(&mut engine, &hidden_sample(&dir)).await;
    let mut codes = Vec::new();
    for (version, (page, content, at)) in [
        (0, "SHOWN-1", [100.0, 560.0]),
        (0, "HIDDEN-1", [100.0, 460.0]),
        (1, "PAGE-2", [100.0, 560.0]),
    ]
    .into_iter()
    .enumerate()
    {
        codes.push(
            place(
                &mut engine,
                doc_id,
                version as u64,
                page,
                "code128",
                json!({ "content": content }),
                at,
            )
            .await,
        );
    }
    let first = objects_of_page(&mut engine, doc_id, 0).await;
    let (red, hidden_code) = (first[1]["id"].as_u64().unwrap(), codes[1]);
    let (shown_box, hidden_box) = (bbox(&first[3]), bbox(&first[4]));
    let second_black = ids_of_page(&mut engine, doc_id, 1).await[0];
    let snapshot = dir.join("快照.pdf");
    let extracted = engine
        .call(
            method::PAGE_EXTRACT,
            json!({
                "docId": doc_id, "pageIds": [0, 1], "path": snapshot,
                "hidden": [red, hidden_code, second_black],
            }),
        )
        .await;
    let hidden = extracted["hidden"].clone();
    assert_eq!(hidden, json!([[1, 4], [0]]), "{extracted}");

    // Print to PDF 的 A4 是 595.32 × 841.92
    let paper = [595.32, 841.92];
    let rect = |left: f64| [left, 700.0, left + 100.0, 750.0];
    for (name, as_image, label, copies) in [
        ("矢量.pdf", false, false, 1),
        ("图片.pdf", true, false, 1),
        ("标签.pdf", false, true, 1),
        // 不逐份：每页连着打两张
        ("两份.pdf", false, false, 2),
    ] {
        let mut settings = print_settings(PRINT_TO_PDF);
        settings["asImage"] = json!(as_image);
        settings["label"] = json!(label);
        settings["copies"] = json!(copies);
        let output = dir.join(name);
        let (lines, success) = finish_job(start_job(&json!({
            "kind": "print", "source": snapshot, "settings": settings,
            "output": output, "hidden": hidden,
        })));
        assert!(success, "{name}: {lines:?}");
        let printed = wait_for_printed_pdf(&mut engine, &output, 2 * copies).await;
        for sheet in 0..2 * copies {
            let what = format!("{name} 第 {} 张", sheet + 1);
            let picture = picture_of_page(&mut engine, printed, sheet).await;
            let checked = engine
                .call(method::PRINT_CHECK, check_params_of_page(printed, sheet))
                .await;
            if sheet < copies {
                assert_eq!(barcode_texts(&checked), ["SHOWN-1"], "{what}");
                assert!(
                    dark_pixels_in(&picture, paper, rect(100.0)) > 3000,
                    "{what}"
                );
                assert!(dark_pixels_in(&picture, paper, shown_box) > 20, "{what}");
                assert_eq!(dark_pixels_in(&picture, paper, hidden_box), 0, "{what}");
                let red_at = preview_rgb(&picture, paper[0], 350.0, paper[1] - 725.0);
                assert_rgb_near(red_at, [255, 255, 255], &what);
            } else {
                assert_eq!(barcode_texts(&checked), ["PAGE-2"], "{what}");
                assert_eq!(dark_pixels_in(&picture, paper, rect(100.0)), 0, "{what}");
            }
        }
    }

    // 原有的内容组整组藏起来（见上一个测试的文件）：打出来只剩组外的黑块
    let source = write_form_pdf(
        &dir,
        "内容组.pdf",
        "q 1 0 0 1 10 10 cm /Fm1 Do Q 0 g 150 150 40 40 re f",
        "0 g 0 0 100 100 re f 1 0 0 rg 20 20 30 30 re f",
    );
    let group_doc = open_path(&mut engine, &source).await;
    let group = engine.objects(group_doc).await[0]["id"].as_u64().unwrap();
    let group_snapshot = dir.join("内容组快照.pdf");
    let extracted = engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": group_doc, "pageIds": [0], "path": group_snapshot, "hidden": [group] }),
        )
        .await;
    let output = dir.join("内容组打印.pdf");
    let (lines, success) = finish_job(start_job(&json!({
        "kind": "print", "source": group_snapshot, "settings": print_settings(PRINT_TO_PDF),
        "output": output, "hidden": extracted["hidden"],
    })));
    assert!(success, "{lines:?}");
    let printed = wait_for_printed_pdf(&mut engine, &output, 1).await;
    let picture = page_picture(&mut engine, printed).await;
    assert_eq!(colored_pixels(&picture), 0, "组里的红块没有打出来");
    let dark = dark_pixels(&picture);
    assert!(
        (1000..2500).contains(&dark),
        "只有组外 40×40 的黑块：{dark}"
    );

    // 序号和要打的页对不上：整个任务不做，说清楚原因
    for wrong in [json!([[50], []]), json!([[0]])] {
        let output = dir.join("不打.pdf");
        let (lines, success) = finish_job(start_job(&json!({
            "kind": "print", "source": snapshot, "settings": print_settings(PRINT_TO_PDF),
            "output": output, "hidden": wrong,
        })));
        assert!(!success, "{lines:?}");
        let message = lines.last().unwrap()["failed"]["message"].as_str().unwrap();
        assert!(message.contains("对不上"), "{message}");
        assert!(!output.exists());
    }
    drop(engine);
}

// ---- 图像裁剪、替换（`obj.imageCrop`、`edit.cropImage`、`edit.replaceImage`，《接口协议》6.4、6.5、12.3）----

/// 置入一张图，裁剪、改回、替换，走完撤销。预览图是整张图，`obj.list` 里裁过的图带 `cropped`、包围盒是露出来的
/// 部分；和现在一样时不算修改；做不了时报参数错误、什么都不变。
#[tokio::test]
async fn an_image_is_cropped_and_replaced_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("crop-e2e");
    let doc_id = open_blank(&mut engine, &dir, "裁剪.pdf", (200.0, 200.0), 1).await;
    // 60×30 像素、没有分辨率信息：按 150 dpi，28.8 × 14.4 pt
    let placed = engine
        .call(
            method::COMP_PLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "at": [40, 60],
                "name": "原图.png", "data": png_base64(60, 30, [200, 30, 10, 255]),
            }),
        )
        .await;
    let id = placed["compId"].as_u64().expect("compId");
    engine.event(event::DOC_CHANGED).await;
    let image = async |engine: &mut Engine| by_id(&engine.objects(doc_id).await, id).clone();
    let original = bbox(&image(&mut engine).await);
    let [left, bottom, right, top] = original;

    let view = engine
        .call(method::OBJ_IMAGE_CROP, json!({ "docId": doc_id, "id": id }))
        .await;
    assert_eq!((&view["width"], &view["height"]), (&json!(60), &json!(30)));
    assert_close(&view["sizePt"][0], 28.8, "宽");
    assert_close(&view["sizePt"][1], 14.4, "高");
    assert_eq!(view["rect"], json!([0.0, 0.0, 1.0, 1.0]));
    let preview = preview_image(&view);
    assert_eq!(preview.dimensions(), (60, 30));
    assert_eq!(preview.get_pixel(30, 15).0, [200, 30, 10, 255]);

    // 露出左半
    let (version, changed) = engine
        .edit(
            method::EDIT_CROP_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 1, "id": id, "rect": [0, 0, 0.5, 1] }),
        )
        .await;
    assert_eq!(version, 2);
    assert_eq!(changed["changes"][0]["modified"], json!([id]), "{changed}");
    let cropped = image(&mut engine).await;
    assert_eq!(cropped["cropped"], true, "{cropped}");
    let got = bbox(&cropped);
    let middle = (left + right) / 2.0;
    for (value, expected) in got.iter().zip([left, bottom, middle, top]) {
        assert!((value - expected).abs() < 0.01, "{got:?}");
    }
    let view = engine
        .call(method::OBJ_IMAGE_CROP, json!({ "docId": doc_id, "id": id }))
        .await;
    assert_eq!(view["rect"], json!([0.0, 0.0, 0.5, 1.0]));
    assert_eq!(preview_image(&view).dimensions(), (60, 30), "预览是整张图");

    // 和现在一样：版本号不变，也不推送
    let same = engine
        .call(
            method::EDIT_CROP_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 2, "id": id, "rect": [0, 0, 0.5, 1] }),
        )
        .await;
    assert_eq!(same["version"], 2);

    // 恢复整张图
    let (version, _) = engine
        .edit(
            method::EDIT_CROP_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 2, "id": id, "rect": null }),
        )
        .await;
    assert_eq!(version, 3);
    let restored = image(&mut engine).await;
    assert!(restored.get("cropped").is_none(), "{restored}");
    assert_eq!(bbox(&restored), original);

    // 替换：放在原来的框里，比例不变，名字是新文件名
    let (version, _) = engine
        .edit(
            method::EDIT_REPLACE_IMAGE,
            json!({
                "docId": doc_id, "baseVersion": 3, "id": id,
                "name": "C:\\图\\新图.png", "data": png_base64(10, 10, [0, 0, 255, 255]),
            }),
        )
        .await;
    assert_eq!(version, 4);
    let replaced = image(&mut engine).await;
    assert_eq!(replaced["image"]["name"], "新图.png", "{replaced}");
    assert_eq!(replaced["image"]["pixelWidth"], 10, "{replaced}");
    let [l, b, r, t] = bbox(&replaced);
    assert!(
        (r - l - (top - bottom)).abs() < 0.01 && (t - b - (top - bottom)).abs() < 0.01,
        "{replaced}"
    );
    assert!(((l + r) - (left + right)).abs() < 0.01, "{replaced}");

    // 做不了：版本号对不上、太小、不是图片、读不了的图片
    let stale = engine
        .call_err(
            method::EDIT_CROP_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 3, "id": id, "rect": [0, 0, 0.5, 0.5] }),
        )
        .await;
    assert_eq!(stale["code"], ErrorCode::VersionConflict.code(), "{stale}");
    let tiny = engine
        .call_err(
            method::EDIT_CROP_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 4, "id": id, "rect": [0, 0, 0.01, 1] }),
        )
        .await;
    assert_eq!(tiny["code"], ErrorCode::InvalidArgument.code(), "{tiny}");
    assert!(
        tiny["message"].as_str().unwrap().contains("1 毫米"),
        "{tiny}"
    );
    let text = engine
        .call(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 4, "pageId": 0, "type": "date", "params": {},
                "at": [20, 150],
            }),
        )
        .await;
    engine.event(event::DOC_CHANGED).await;
    let not_image = engine
        .call_err(
            method::OBJ_IMAGE_CROP,
            json!({ "docId": doc_id, "id": text["compId"] }),
        )
        .await;
    assert_eq!(not_image["code"], ErrorCode::InvalidArgument.code());
    assert_eq!(not_image["message"], "请选择一张图片", "{not_image}");
    let broken = engine
        .call_err(
            method::EDIT_REPLACE_IMAGE,
            json!({ "docId": doc_id, "baseVersion": 5, "id": id, "name": "坏.png", "data": "AAAA" }),
        )
        .await;
    assert_eq!(broken["code"], ErrorCode::CompInvalid.code(), "{broken}");

    // 撤销到置入之后，和原来一样
    for _ in 0..4 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    let back = image(&mut engine).await;
    assert_eq!(bbox(&back), original);
    assert_eq!(back["image"]["name"], "原图.png", "{back}");
}

// ---- 导出原图（`obj.imageSource`、`obj.exportImage`，《接口协议》12.3）----

/// 置入一张 JPEG、一张半透明的 PNG，导出来和放进去的一样（JPEG 逐字节、PNG 逐像素）；格式对不上、写不了、写到
/// 开着的文档上、编号没有时报错。导出不算修改。
#[tokio::test]
async fn original_pictures_are_exported_over_the_pipe() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("original-e2e");
    let doc_id = open_blank(&mut engine, &dir, "原图.pdf", (200.0, 200.0), 1).await;
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
        .encode_image(&image::RgbImage::from_fn(40, 30, |x, y| {
            image::Rgb([(x * 6) as u8, (y * 8) as u8, 90])
        }))
        .unwrap();
    let mut ids = Vec::new();
    for (version, at, name, data) in [
        (0, [20, 20], "照片.jpg", STANDARD.encode(&jpeg)),
        (
            1,
            [20, 100],
            "图.png",
            png_base64(60, 30, [200, 30, 10, 128]),
        ),
    ] {
        let placed = engine
            .call(
                method::COMP_PLACE_IMAGE,
                json!({
                    "docId": doc_id, "baseVersion": version, "pageId": 0, "at": at,
                    "name": name, "data": data,
                }),
            )
            .await;
        ids.push(placed["compId"].as_u64().expect("compId"));
        engine.event(event::DOC_CHANGED).await;
    }
    let [photo, logo] = ids[..] else {
        unreachable!()
    };

    let source = engine
        .call(
            method::OBJ_IMAGE_SOURCE,
            json!({ "docId": doc_id, "id": photo }),
        )
        .await;
    assert_eq!(
        source,
        json!({ "format": "jpeg", "width": 40, "height": 30 })
    );
    let target = dir.join("照片-原图.jpg");
    let written = engine
        .call(
            method::OBJ_EXPORT_IMAGE,
            json!({ "docId": doc_id, "id": photo, "path": target, "format": "jpeg" }),
        )
        .await;
    assert_eq!(written, source);
    assert!(std::fs::read(&target).unwrap() == jpeg);

    let target = dir.join("图-原图.png");
    // 同名的文件换掉
    std::fs::write(&target, b"old").unwrap();
    let written = engine
        .call(
            method::OBJ_EXPORT_IMAGE,
            json!({ "docId": doc_id, "id": logo, "path": target, "format": "png" }),
        )
        .await;
    assert_eq!(
        written,
        json!({ "format": "png", "width": 60, "height": 30 })
    );
    let picture = image::open(&target).unwrap().to_rgba8();
    assert_eq!(picture.dimensions(), (60, 30));
    assert!(picture.pixels().all(|p| p.0 == [200, 30, 10, 128]));

    let export = |id: u64, path: PathBuf, format: &str| json!({ "docId": doc_id, "id": id, "path": path, "format": format });
    for (params, code, message) in [
        (
            export(photo, dir.join("换过.png"), "png"),
            ErrorCode::InvalidArgument,
            "图片已经换过，请重新导出",
        ),
        (
            export(photo, dir.join("没有这个目录").join("图.jpg"), "jpeg"),
            ErrorCode::WriteFailed,
            "保存的位置不存在",
        ),
        (
            export(photo, dir.join("原图.pdf"), "jpeg"),
            ErrorCode::InvalidArgument,
            "不能存到正开着的文档上",
        ),
    ] {
        let error = engine.call_err(method::OBJ_EXPORT_IMAGE, params).await;
        assert_eq!(error["code"], code.code(), "{error}");
        assert_eq!(error["message"], message, "{error}");
    }
    let missing = engine
        .call_err(
            method::OBJ_IMAGE_SOURCE,
            json!({ "docId": doc_id, "id": 999 }),
        )
        .await;
    assert_eq!(
        missing["code"],
        ErrorCode::ObjectNotFound.code(),
        "{missing}"
    );

    // 写出的只有那两个文件，没有留下临时文件
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["原图.pdf", "图-原图.png", "照片-原图.jpg"]);
    // 撤销的还是置入第二张图那一步
    let (version, _) = engine
        .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
        .await;
    assert_eq!(version, 3);
    let objects = engine.objects(doc_id).await;
    assert_eq!(objects.len(), 1, "{objects:?}");
}

/// `color.document` 第一页里第一个 `space` 色彩空间的色板。
fn swatch_of(pages: &Value, space: &str) -> Value {
    pages[0]["colors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|used| &used["swatch"])
        .find(|swatch| swatch["color"]["space"] == space)
        .unwrap_or_else(|| panic!("没有 {space} 色：{pages}"))
        .clone()
}

/// 颜色（《接口协议》`color.*`、`edit.setStyle`、`edit.insertShape`）：文档里的专色认得出名字，画形状、改描边、
/// 改文字颜色，吸管吸回原色；存盘重开还是专色；撤销。
#[tokio::test]
async fn spot_and_cmyk_colours_travel_over_the_pipe_and_survive_saving() {
    let dir = TempDir::new("colour-e2e");
    let file = dir.join("提单.pdf");
    std::fs::copy(sample("freight-bl-composite.pdf"), &file).unwrap();
    let path = file.to_string_lossy().into_owned();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let doc_id = doc["docId"].as_u64().unwrap();

    let query = json!({ "docId": doc_id, "pageIds": [0] });
    let pages = engine.call(method::COLOR_DOCUMENT, query.clone()).await;
    assert_eq!(pages[0]["pageId"], 0);
    let spot = swatch_of(&pages, "named");
    assert_eq!(
        spot["named"],
        json!({ "kind": "separation", "colorants": ["SampleStampRed"] })
    );
    let cmyk = swatch_of(&pages, "cmyk");
    let shown = engine
        .call(
            method::COLOR_SHOW,
            json!({ "docId": doc_id, "color": spot["color"] }),
        )
        .await;
    assert_eq!(shown["rgb"], spot["rgb"]);

    // 右下角的空白处画一个专色填充、CMYK 描边的矩形（页面高 440 pt，显示坐标 y 向下）
    let placed = engine
        .call(
            method::EDIT_INSERT_SHAPE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "shape": "rect",
                "from": [250, 385], "to": [290, 410],
                "style": {
                    "fill": spot["color"], "stroke": cmyk["color"],
                    "lineWidth": 2, "dash": "solid", "opacity": 1,
                },
            }),
        )
        .await;
    let shape = placed["compId"].as_u64().unwrap();
    engine.event(event::DOC_CHANGED).await;
    let colors = engine
        .call(
            method::COLOR_OBJECTS,
            json!({ "docId": doc_id, "ids": [shape] }),
        )
        .await;
    assert_eq!(colors[0]["id"], shape);
    assert_eq!(colors[0]["fill"]["color"], spot["color"]);
    assert_eq!(colors[0]["stroke"]["color"]["space"], "cmyk");

    // 吸管点在矩形中间（PDF 用户空间），得到原来的专色
    let picked = engine
        .call(
            method::COLOR_PICK,
            json!({ "docId": doc_id, "pageId": 0, "point": [270, 42.5], "scale": 2 }),
        )
        .await;
    assert_eq!(
        (&picked["source"], &picked["object"]),
        (&json!("fill"), &json!(shape)),
        "{picked}"
    );
    assert_eq!(picked["swatch"]["color"], spot["color"]);

    // 描边换成另一个浓度的专色；文字改成 CMYK，记成看到的 RGB
    let mut tint = spot["color"].clone();
    tint["components"] = json!([0.5]);
    engine
        .edit(
            method::EDIT_SET_STYLE,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": [shape], "stroke": tint }),
        )
        .await;
    let text = engine
        .objects(doc_id)
        .await
        .iter()
        .find(|o| o["kind"] == "text")
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    engine
        .edit(
            method::EDIT_SET_STYLE,
            json!({ "docId": doc_id, "baseVersion": 2, "ids": [text], "fill": cmyk["color"] }),
        )
        .await;
    let colors = engine
        .call(
            method::COLOR_OBJECTS,
            json!({ "docId": doc_id, "ids": [shape, text] }),
        )
        .await;
    assert_eq!(colors[0]["fill"]["color"], spot["color"]);
    assert_eq!(colors[0]["stroke"]["color"]["components"], json!([0.5]));
    assert_eq!(colors[1]["fill"]["color"]["space"], "rgb");
    assert_eq!(colors[1]["fill"]["rgb"], cmyk["rgb"]);

    // 不认识的编号、页面外的点、没有的页都按参数不合法拒绝
    let unknown = json!({ "space": "named", "components": [1.0], "id": 999 });
    for (method, params) in [
        (
            method::COLOR_SHOW,
            json!({ "docId": doc_id, "color": unknown }),
        ),
        (
            method::EDIT_SET_STYLE,
            json!({ "docId": doc_id, "baseVersion": 3, "ids": [shape], "fill": unknown }),
        ),
        (
            method::COLOR_PICK,
            json!({ "docId": doc_id, "pageId": 0, "point": [1000, 0], "scale": 1 }),
        ),
        (
            method::COLOR_DOCUMENT,
            json!({ "docId": doc_id, "pageIds": [0, 5] }),
        ),
    ] {
        let refused = engine.call_err(method, params).await;
        assert_eq!(
            refused["code"],
            ErrorCode::InvalidArgument.code(),
            "{method}: {refused}"
        );
    }

    // 存盘重开：专色还是专色，名字没变
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    engine.event(event::DOC_SAVED).await;
    let again = engine.call(method::DOC_OPEN, json!({ "path": path })).await;
    let again_id = again["docId"].as_u64().unwrap();
    let last = engine.objects(again_id).await.last().unwrap()["id"]
        .as_u64()
        .unwrap();
    let colors = engine
        .call(
            method::COLOR_OBJECTS,
            json!({ "docId": again_id, "ids": [last] }),
        )
        .await;
    for side in ["fill", "stroke"] {
        assert_eq!(
            colors[0][side]["named"]["colorants"],
            json!(["SampleStampRed"]),
            "{colors}"
        );
    }
    assert_eq!(colors[0]["stroke"]["color"]["components"], json!([0.5]));

    // 撤销三步，页面上的颜色和原来一样
    for _ in 0..3 {
        engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
    }
    assert_eq!(engine.call(method::COLOR_DOCUMENT, query).await, pages);
}

/// 复制、粘贴、复制对象（《接口协议》`clipboard.copy`、`edit.paste`、`edit.duplicate`）：提单样本上复制两行字，粘到
/// 指定位置、再复制一份，新对象带 `added`，撤销回原样；记号对不上、要复制的对象不在同一页拒绝。
#[tokio::test]
async fn objects_are_copied_pasted_and_duplicated_over_the_pipe() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let doc_id = engine.open("freight-bl-composite.pdf").await;
    let before = engine.objects(doc_id).await;
    let picked: Vec<u64> = before
        .iter()
        .filter(|o| o["kind"] == "text")
        .take(2)
        .map(|o| o["id"].as_u64().unwrap())
        .collect();
    let copied = engine
        .call(
            method::CLIPBOARD_COPY,
            json!({ "docId": doc_id, "ids": picked }),
        )
        .await;
    assert_eq!(copied["count"], 2, "{copied}");
    assert_eq!(
        copied["bounds"].as_array().map(Vec::len),
        Some(4),
        "{copied}"
    );
    let token = copied["token"].as_str().expect("token");

    let paste = |version: u64, token: &str| {
        json!({
            "docId": doc_id, "baseVersion": version, "pageId": 0, "token": token, "at": [150, 100],
        })
    };
    let stale = engine
        .call_err(method::EDIT_PASTE, paste(0, "没复制过"))
        .await;
    assert_eq!(stale["code"], ErrorCode::InvalidArgument.code(), "{stale}");
    assert_eq!(
        stale["message"], "剪贴板里的内容已经没有了，请重新复制",
        "{stale}"
    );

    let pasted = engine.call(method::EDIT_PASTE, paste(0, token)).await;
    assert_eq!(pasted["version"], 1, "{pasted}");
    let new: Vec<u64> = serde_json::from_value(pasted["ids"].clone()).unwrap();
    assert_eq!(new.len(), 2, "{pasted}");
    let (_, changed) = engine.event(event::DOC_CHANGED).await;
    assert_eq!(changed["changes"][0]["added"], json!(new), "{changed}");

    let duplicated = engine
        .call(
            method::EDIT_DUPLICATE,
            json!({ "docId": doc_id, "baseVersion": 1, "ids": new, "offset": [8, -8] }),
        )
        .await;
    assert_eq!(duplicated["version"], 2, "{duplicated}");
    engine.event(event::DOC_CHANGED).await;
    let after = engine.objects(doc_id).await;
    assert_eq!(after.len(), before.len() + 4);
    let top: Vec<(u64, &Value)> = after[before.len()..]
        .iter()
        .map(|o| (o["id"].as_u64().unwrap(), &o["added"]))
        .collect();
    let copies: Vec<u64> = serde_json::from_value(duplicated["ids"].clone()).unwrap();
    let expected: Vec<(u64, &Value)> = new
        .iter()
        .chain(&copies)
        .map(|&id| (id, &Value::Bool(true)))
        .collect();
    assert_eq!(top, expected);

    for version in [3, 4] {
        let (next, _) = engine
            .edit(method::HISTORY_UNDO, json!({ "docId": doc_id }))
            .await;
        assert_eq!(next, version);
    }
    let undone = engine.objects(doc_id).await;
    assert_eq!(undone, before);
    // 撤销掉的对象复制不了；复制失败时原来的剪贴板不动
    let gone = engine
        .call_err(
            method::CLIPBOARD_COPY,
            json!({ "docId": doc_id, "ids": [new[0]] }),
        )
        .await;
    assert_eq!(gone["code"], ErrorCode::ObjectNotFound.code(), "{gone}");
    let (version, _) = engine.edit(method::EDIT_PASTE, paste(4, token)).await;
    assert_eq!(version, 5);
}

// ---- 加密文档的权限（《接口协议》12.1）----

/// `/P`（有符号 32 位）：全许可是 -4，第 3、4、5、11、12 位分别是打印、修改、复制、组装、高质量打印。
const ALLOW_ALL: i32 = -4;
const NO_PRINT: i32 = -4 & !0x4;
const NO_MODIFY: i32 = -4 & !0x8;
const NO_COPY: i32 = -4 & !0x10;
const NO_ASSEMBLE_ONLY: i32 = -4 & !0x400;
const NO_MODIFY_OR_ASSEMBLE: i32 = -4 & !0x408;
const LOW_QUALITY: i32 = -4 & !0x800;
const ALLOW_NOTHING: i32 = -4 & !0xc1c;

/// 一个放样本的临时目录。
fn permission_dir(name: &str) -> TempDir {
    TempDir::new(&format!("permission-{name}"))
}

fn write_encrypted(path: &std::path::Path, sample: Encrypted<'_>) {
    std::fs::write(path, sample.build()).unwrap();
}

fn permissions_json(modify: bool, assemble: bool, copy: bool, print: &str) -> Value {
    json!({ "modify": modify, "assemble": assemble, "copy": copy, "print": print })
}

/// `DocInfo.permissions`，没有时是 null。
fn permissions_of(doc: &Value) -> Value {
    doc.get("permissions").cloned().unwrap_or(Value::Null)
}

/// 画一个矩形的 `edit.insertShape`。
fn draw(doc_id: u64, version: u64) -> Value {
    json!({
        "docId": doc_id, "baseVersion": version, "pageId": 0, "shape": "rect",
        "from": [10, 10], "to": [40, 40],
        "style": {
            "fill": { "space": "rgb", "components": [1.0, 0.0, 0.0] },
            "lineWidth": 1, "dash": "solid", "opacity": 1,
        },
    })
}

impl Engine {
    /// 发请求等响应：失败时返回错误。
    async fn failure(&mut self, method: &str, params: Value) -> Option<Value> {
        let id = self.send(method, params).await;
        self.response(id).await.1.err()
    }

    /// 打开一份加密的样本，给了密码就带上。
    async fn open_encrypted(&mut self, path: &std::path::Path, password: Option<&str>) -> Value {
        let mut params = json!({ "path": path });
        if let Some(password) = password {
            params["password"] = json!(password);
        }
        self.call(method::DOC_OPEN, params).await
    }

    async fn unlock(&mut self, doc_id: u64, password: &str) -> Result<Value, Value> {
        let params = json!({ "docId": doc_id, "ownerPassword": password });
        let id = self.send(method::DOC_UNLOCK, params).await;
        self.response(id).await.1
    }

    async fn close(&mut self, doc_id: u64) {
        self.call(method::DOC_CLOSE, json!({ "docId": doc_id }))
            .await;
    }
}

/// 加了密的文件打开时带着作者不许的事（`DocInfo.permissions`），页面内容解得开；不许的操作报 2006，许可的照做。
/// R2（40 位 RC4）没有第 9–12 位：组装看第 4 位，能打印就是高质量。
#[tokio::test]
async fn encrypted_documents_report_and_enforce_what_the_author_forbids() {
    let dir = permission_dir("report");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for handler in ALL_HANDLERS {
        let r2 = handler == Handler::Rc4_40;
        let low = if r2 {
            Value::Null
        } else {
            permissions_json(true, true, true, "low")
        };
        let cases = [
            (ALLOW_ALL, Value::Null),
            (NO_PRINT, permissions_json(true, true, true, "none")),
            (NO_COPY, permissions_json(true, true, false, "full")),
            (NO_MODIFY, permissions_json(false, !r2, true, "full")),
            (
                NO_MODIFY_OR_ASSEMBLE,
                permissions_json(false, false, true, "full"),
            ),
            (NO_ASSEMBLE_ONLY, Value::Null),
            (LOW_QUALITY, low),
            (ALLOW_NOTHING, permissions_json(false, false, false, "none")),
        ];
        for (index, (bits, expected)) in cases.into_iter().enumerate() {
            let what = format!("{handler:?} /P {bits}");
            let file = dir.join(format!("{handler:?}-{index}.pdf"));
            write_encrypted(&file, Encrypted::new(handler, "", "owner", bits));
            let doc = engine.open_encrypted(&file, None).await;
            assert_eq!(permissions_of(&doc), expected, "{what}: {doc}");
            assert_eq!(doc["encrypted"], true, "{what}");
            let doc_id = doc["docId"].as_u64().unwrap();
            // 内容解对了：矩形、图片、文字
            let objects = engine.objects(doc_id).await;
            let mut kinds: Vec<&str> = objects.iter().filter_map(|o| o["kind"].as_str()).collect();
            kinds.sort_unstable();
            assert_eq!(kinds, ["image", "path", "text"], "{what}");

            let allowed = |need: &str| match need {
                "print" => expected["print"] != "none",
                need => expected[need] != false,
            };
            let ids = json!([objects[0]["id"]]);
            let extracted = dir.join(format!("{handler:?}-{index}-print.pdf"));
            let actions = [
                (
                    method::CLIPBOARD_COPY,
                    "copy",
                    json!({ "docId": doc_id, "ids": ids }),
                ),
                (
                    method::PAGE_EXTRACT,
                    "print",
                    json!({ "docId": doc_id, "pageIds": [0], "path": extracted, "purpose": "print" }),
                ),
                (
                    method::PAGE_ROTATE,
                    "assemble",
                    json!({ "docId": doc_id, "baseVersion": 0, "pageIds": [0], "angle": 90 }),
                ),
            ];
            for (name, need, params) in actions {
                let refused = engine.failure(name, params).await;
                match refused {
                    None => assert!(allowed(need), "{what}: {name} 应该被拒"),
                    Some(error) => {
                        assert!(!allowed(need), "{what}: {name} 不该被拒：{error}");
                        assert_eq!(error["code"], ErrorCode::PermissionDenied.code(), "{error}");
                        assert_eq!(error["data"]["need"], need, "{what}: {error}");
                    }
                }
            }
            // 改对象另开一份试：上面旋转成功的话版本号变了
            let second = engine.open_encrypted(&file, None).await;
            let second_id = second["docId"].as_u64().unwrap();
            let refused = engine
                .failure(method::EDIT_INSERT_SHAPE, draw(second_id, 0))
                .await;
            assert_eq!(refused.is_none(), allowed("modify"), "{what}: {refused:?}");
            if let Some(error) = refused {
                assert_eq!(error["message"], "作者不允许修改这份文档", "{error}");
            }
            engine.close(doc_id).await;
            engine.close(second_id).await;
        }
    }
    drop(engine);
}

/// `doc.unlock` 只认权限密码：打开密码、空的、错的都是 2003。解开以后不再拦；解锁不动文档：版本号、撤销记录、
/// 对象编号不变，之前的修改还能撤销。
#[tokio::test]
async fn doc_unlock_accepts_only_the_owner_password_and_leaves_the_document_alone() {
    let dir = permission_dir("unlock");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for handler in ALL_HANDLERS {
        let what = format!("{handler:?}");
        let file = dir.join(format!("{what}.pdf"));
        write_encrypted(
            &file,
            Encrypted::new(handler, "打开", "权限", ALLOW_NOTHING),
        );
        let required = engine
            .call_err(method::DOC_OPEN, json!({ "path": file }))
            .await;
        assert_eq!(required["code"], ErrorCode::PasswordRequired.code());
        let doc = engine.open_encrypted(&file, Some("打开")).await;
        let doc_id = doc["docId"].as_u64().unwrap();
        for wrong in ["打开", "", "错的", "权限\0"] {
            let error = engine.unlock(doc_id, wrong).await.unwrap_err();
            assert_eq!(
                error["code"],
                ErrorCode::PasswordWrong.code(),
                "{what} {wrong:?}: {error}"
            );
        }
        let before = engine.objects(doc_id).await;
        let unlocked = engine.unlock(doc_id, "权限").await.unwrap();
        assert_eq!(permissions_of(&unlocked), Value::Null, "{what}: {unlocked}");
        assert_eq!(unlocked["version"], doc["version"], "{what}");
        assert_eq!(engine.objects(doc_id).await, before, "{what}");
        let (version, _) = engine
            .edit(method::EDIT_INSERT_SHAPE, draw(doc_id, 0))
            .await;
        assert_eq!(version, 1, "{what}");
        // 解开过的不再核对
        assert!(engine.unlock(doc_id, "随便").await.is_ok());
        engine.close(doc_id).await;

        // 许可修改、不许复制：解开之前改过的，解开之后撤销记录照旧
        let file = dir.join(format!("{what}-copy.pdf"));
        write_encrypted(&file, Encrypted::new(handler, "", "权限", NO_COPY));
        let doc = engine.open_encrypted(&file, None).await;
        let doc_id = doc["docId"].as_u64().unwrap();
        engine
            .edit(method::EDIT_INSERT_SHAPE, draw(doc_id, 0))
            .await;
        let params = json!({ "docId": doc_id });
        let history = engine.call(method::HISTORY_LIST, params.clone()).await;
        let objects = engine.objects(doc_id).await;
        let unlocked = engine.unlock(doc_id, "权限").await.unwrap();
        assert_eq!(unlocked["version"], 1, "{what}: {unlocked}");
        assert_eq!(
            engine.call(method::HISTORY_LIST, params.clone()).await,
            history
        );
        assert_eq!(engine.objects(doc_id).await, objects);
        let (version, _) = engine.edit(method::HISTORY_UNDO, params).await;
        assert_eq!(version, 2);
        engine.close(doc_id).await;
    }
    drop(engine);
}

/// 改过再存（解开以后改的、本来就许可改的），存回原文件和另存为都照旧加密：打开密码、权限密码、权限逐项不变。
#[tokio::test]
async fn saving_keeps_both_passwords_and_the_permissions() {
    let dir = permission_dir("save");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for handler in ALL_HANDLERS {
        for (bits, unlock) in [(ALLOW_NOTHING, true), (NO_COPY, false)] {
            let what = format!("{handler:?} /P {bits}");
            let file = dir.join(format!("{handler:?}-{unlock}.pdf"));
            let other = dir.join(format!("{handler:?}-{unlock}-另存.pdf"));
            write_encrypted(&file, Encrypted::new(handler, "打开", "权限", bits));
            let doc = engine.open_encrypted(&file, Some("打开")).await;
            let restricted = permissions_of(&doc);
            assert_ne!(restricted, Value::Null, "{what}");
            let doc_id = doc["docId"].as_u64().unwrap();
            if unlock {
                engine.unlock(doc_id, "权限").await.unwrap();
            }
            engine
                .edit(method::EDIT_INSERT_SHAPE, draw(doc_id, 0))
                .await;
            engine
                .call(method::DOC_SAVE, json!({ "docId": doc_id }))
                .await;
            engine
                .call(method::DOC_SAVE, json!({ "docId": doc_id, "path": other }))
                .await;
            engine.close(doc_id).await;

            for path in [&file, &other] {
                let bytes = std::fs::read(path).unwrap();
                assert!(
                    bytes.windows(8).any(|w| w == b"/Encrypt"),
                    "{what}: 存出来的应该还是加密的"
                );
                let required = engine
                    .call_err(method::DOC_OPEN, json!({ "path": path }))
                    .await;
                assert_eq!(
                    required["code"],
                    ErrorCode::PasswordRequired.code(),
                    "{what}"
                );

                let doc = engine.open_encrypted(path, Some("打开")).await;
                assert_eq!(permissions_of(&doc), restricted, "{what}: {doc}");
                let doc_id = doc["docId"].as_u64().unwrap();
                assert_eq!(engine.objects(doc_id).await.len(), 4, "{what}");
                let wrong = engine.unlock(doc_id, "打开").await.unwrap_err();
                assert_eq!(wrong["code"], ErrorCode::PasswordWrong.code(), "{what}");
                engine.unlock(doc_id, "权限").await.unwrap();
                engine.close(doc_id).await;

                let doc = engine.open_encrypted(path, Some("权限")).await;
                assert_eq!(permissions_of(&doc), Value::Null, "{what}: {doc}");
                engine.close(doc["docId"].as_u64().unwrap()).await;
            }
        }
    }
    drop(engine);
}

/// 缺 `/ID` 的旧式加密文件（修订 2–4）：不管拿哪个密码打开，存回原文件、另存为、另存为模板以后，两个密码照旧能开、
/// 权限不变。原样交给 PDFium 的话会补一个随机的 `/ID`：修订 2、3 的按手上的口令另做密钥（拿权限密码打开的，打开密码
/// 就不认了），修订 4 的怎么也存不对。打开时只在内存里补，磁盘上的文件不动。
#[tokio::test]
async fn encrypted_files_without_an_id_keep_both_passwords_after_saving() {
    let dir = permission_dir("no-id");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for handler in [Handler::Rc4_40, Handler::Rc4_128, Handler::Aes128] {
        for opened_with in ["打开", "权限"] {
            let what = format!("{handler:?} 用{opened_with}密码打开");
            let file = dir.join(format!("{handler:?}-{opened_with}.pdf"));
            let other = dir.join(format!("{handler:?}-{opened_with}-另存.pdf"));
            let template = dir.join(format!("{handler:?}-{opened_with}-模板.pdf"));
            let sample = Encrypted {
                no_id: true,
                ..Encrypted::new(handler, "打开", "权限", NO_COPY)
            };
            write_encrypted(&file, sample);
            let doc = engine.open_encrypted(&file, Some(opened_with)).await;
            assert_eq!(std::fs::read(&file).unwrap(), sample.build(), "{what}");
            let doc_id = doc["docId"].as_u64().unwrap();
            engine
                .edit(method::EDIT_INSERT_SHAPE, draw(doc_id, 0))
                .await;
            engine
                .call(method::DOC_SAVE, json!({ "docId": doc_id }))
                .await;
            engine
                .call(method::DOC_SAVE, json!({ "docId": doc_id, "path": other }))
                .await;
            let mut saved = vec![&file, &other];
            // 另存为模板要许可复制
            if opened_with == "权限" {
                let params = json!({ "docId": doc_id, "path": template });
                engine.call(method::DOC_EXPORT_TEMPLATE, params).await;
                saved.push(&template);
            }
            engine.close(doc_id).await;

            for path in saved {
                let what = format!("{what}，{}", path.display());
                let doc = engine.open_encrypted(path, Some("打开")).await;
                assert_eq!(
                    permissions_of(&doc),
                    permissions_json(true, true, false, "full"),
                    "{what}: {doc}"
                );
                let doc_id = doc["docId"].as_u64().unwrap();
                assert_eq!(engine.objects(doc_id).await.len(), 4, "{what}");
                engine.close(doc_id).await;
                let doc = engine.open_encrypted(path, Some("权限")).await;
                assert_eq!(permissions_of(&doc), Value::Null, "{what}: {doc}");
                engine.close(doc["docId"].as_u64().unwrap()).await;
            }
        }
    }
    drop(engine);
}

/// `method::ALL` 里的每个方法发到一份什么都不许的文档上：正好这些报 2006（`data.need` 是缺的那一样），别的都不是
/// 因为权限被拒。
#[tokio::test]
async fn every_method_that_needs_a_permission_is_refused_at_the_door() {
    let dir = permission_dir("methods");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let file = dir.join("锁住.pdf");
    write_encrypted(
        &file,
        Encrypted::new(Handler::Aes256, "", "owner", ALLOW_NOTHING),
    );
    let doc_id = engine.open_encrypted(&file, None).await["docId"]
        .as_u64()
        .unwrap();

    let copy = [
        method::CLIPBOARD_COPY,
        method::OBJ_IMAGE_SOURCE,
        method::OBJ_EXPORT_IMAGE,
        method::RENDER_REGION,
        method::PAGE_EXTRACT,
    ];
    let modify = [
        method::EDIT_TRANSFORM,
        method::EDIT_TRANSFORM_EACH,
        method::EDIT_SET_TEXT,
        method::EDIT_SET_TEXT_FONT,
        method::EDIT_SET_STYLE,
        method::EDIT_Z_ORDER,
        method::EDIT_DELETE,
        method::EDIT_PASTE,
        method::EDIT_DUPLICATE,
        method::EDIT_GROUP,
        method::EDIT_UNGROUP,
        method::EDIT_REGROUP,
        method::EDIT_SET_META,
        method::EDIT_EXPLODE_FORM,
        method::EDIT_CROP_IMAGE,
        method::EDIT_SET_CLIP,
        method::EDIT_REPLACE_IMAGE,
        method::EDIT_INSERT_SHAPE,
        method::COMP_PLACE,
        method::COMP_PLACE_IMAGE,
        method::COMP_PLACE_SEAM_SEAL,
        method::COMP_UPDATE,
        method::COMP_SET_FIELD,
        method::COMP_SET_TAB_ORDER,
        method::COMP_DISSOLVE,
        method::PAGE_DESKEW,
        method::OCR_APPLY_LAYER,
        method::OCR_APPLY_LAYERS,
        // 批量生成要改也要复制，先说缺修改
        method::BATCH_PREPARE,
    ];
    let assemble = [
        method::PAGE_ROTATE,
        method::PAGE_SET_CROP_BOX,
        method::PAGE_DELETE,
        method::PAGE_INSERT,
        method::PAGE_MOVE,
    ];
    for (_, name) in method::ALL {
        // 这几个不对着文档，或者会把引擎停住、关掉文档
        if name.starts_with("bench.")
            || [
                method::SESSION_HELLO,
                method::SESSION_SHUTDOWN,
                method::DOC_CLOSE,
            ]
            .contains(name)
        {
            continue;
        }
        let need = [
            ("copy", &copy[..]),
            ("modify", &modify),
            ("assemble", &assemble),
        ]
        .into_iter()
        .find(|(_, methods)| methods.contains(name))
        .map(|(need, _)| need);
        let error = engine.failure(name, json!({ "docId": doc_id })).await;
        match need {
            Some(need) => {
                let error = error.unwrap_or_else(|| panic!("{name} 应该被拒"));
                assert_eq!(
                    error["code"],
                    ErrorCode::PermissionDenied.code(),
                    "{name}: {error}"
                );
                assert_eq!(error["data"], json!({ "need": need }), "{name}: {error}");
            }
            None => assert!(
                error.is_none_or(|e| e["code"] != ErrorCode::PermissionDenied.code()),
                "{name} 不该因为权限被拒"
            ),
        }
    }
    let print = engine
        .failure(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "purpose": "print" }),
        )
        .await
        .unwrap();
    assert_eq!(print["data"], json!({ "need": "print" }), "{print}");
    assert_eq!(print["message"], "作者不允许打印这份文档");
    drop(engine);
}

/// 两个密码一样、权限密码没设、打开密码是空的：PDFium 把非空的密码先当权限密码试，对了就什么都许可。
#[tokio::test]
async fn pdfium_tells_the_two_passwords_apart() {
    let dir = permission_dir("passwords");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let full = Value::Null;
    let locked = permissions_json(false, false, false, "none");
    for handler in ALL_HANDLERS {
        let what = format!("{handler:?}");
        // 一样：拿它打开就是用权限密码打开的
        let file = dir.join(format!("{what}-一样.pdf"));
        write_encrypted(
            &file,
            Encrypted::new(handler, "一样", "一样", ALLOW_NOTHING),
        );
        let doc = engine.open_encrypted(&file, Some("一样")).await;
        assert_eq!(permissions_of(&doc), full, "{what}: {doc}");

        // 权限密码没设，按规范拿打开密码算 O：R2–R4 输打开密码就解开了；R6 的 O 照空串算，解不开
        let file = dir.join(format!("{what}-没设.pdf"));
        let unset = Encrypted {
            owner: None,
            ..Encrypted::new(handler, "打开", "", ALLOW_NOTHING)
        };
        write_encrypted(&file, unset);
        let doc = engine.open_encrypted(&file, Some("打开")).await;
        if handler == Handler::Aes256 {
            assert_eq!(permissions_of(&doc), locked, "{what}: {doc}");
        } else {
            assert_eq!(permissions_of(&doc), full, "{what}: {doc}");
        }

        // 权限密码照空串算：哪个密码都解不开（空密码从不当权限密码试）
        let file = dir.join(format!("{what}-空.pdf"));
        write_encrypted(&file, Encrypted::new(handler, "打开", "", ALLOW_NOTHING));
        let doc = engine.open_encrypted(&file, Some("打开")).await;
        assert_eq!(permissions_of(&doc), locked, "{what}: {doc}");
        let doc_id = doc["docId"].as_u64().unwrap();
        for password in ["打开", ""] {
            let error = engine.unlock(doc_id, password).await.unwrap_err();
            assert_eq!(error["code"], ErrorCode::PasswordWrong.code(), "{what}");
        }

        // 打开密码是空的：不问密码就打开，权限密码能解开，也能直接拿它打开
        let file = dir.join(format!("{what}-不问.pdf"));
        write_encrypted(&file, Encrypted::new(handler, "", "权限", ALLOW_NOTHING));
        let doc = engine.open_encrypted(&file, None).await;
        assert_eq!(permissions_of(&doc), locked, "{what}: {doc}");
        let doc_id = doc["docId"].as_u64().unwrap();
        let error = engine.unlock(doc_id, "").await.unwrap_err();
        assert_eq!(error["code"], ErrorCode::PasswordWrong.code(), "{what}");
        assert!(engine.unlock(doc_id, "权限").await.is_ok(), "{what}");
        let doc = engine.open_encrypted(&file, Some("权限")).await;
        assert_eq!(permissions_of(&doc), full, "{what}: {doc}");
    }
    drop(engine);
}

/// 崩溃恢复（方案 9.3）：解开过、改过的文档恢复出来还是有限制的（备份照样加密），修改还在；要再解一次。
#[tokio::test]
async fn restored_documents_are_restricted_again() {
    let dir = permission_dir("restore");
    let file = dir.join("锁住.pdf");
    write_encrypted(
        &file,
        Encrypted::new(Handler::Aes128, "", "权限", ALLOW_NOTHING),
    );
    let recovery = dir.join("session.json");
    let mut first = Engine::start_with(
        Some(recovery.clone()),
        &[("MAGPDF_RECOVERY_INTERVAL_MS", "200")],
    )
    .await;
    first.hello().await;
    let doc_id = first.open_encrypted(&file, None).await["docId"]
        .as_u64()
        .unwrap();
    first.unlock(doc_id, "权限").await.unwrap();
    first.edit(method::EDIT_INSERT_SHAPE, draw(doc_id, 0)).await;
    let started = Instant::now();
    let snapshot = loop {
        let state = first.recovery_state();
        if let Some(path) = state["docs"][0]["snapshot"].as_str()
            && std::path::Path::new(path).is_file()
        {
            break path.to_owned();
        }
        assert!(started.elapsed() < STEP_TIMEOUT, "没有备份：{state}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let bytes = std::fs::read(&snapshot).unwrap();
    assert!(bytes.windows(8).any(|w| w == b"/Encrypt"), "备份要加密");
    first.child.kill().unwrap();
    first.child.wait().unwrap();
    first.recovery = PathBuf::new();
    drop(first);

    let mut second = Engine::start(Some(recovery)).await;
    let hello = second.hello().await;
    let restored = &hello["restored"][0];
    assert_eq!(restored["unsaved"], true, "{hello}");
    assert_eq!(
        permissions_of(restored),
        permissions_json(false, false, false, "none"),
        "{hello}"
    );
    let doc_id = restored["docId"].as_u64().unwrap();
    assert_eq!(second.objects(doc_id).await.len(), 4, "修改还在");
    let refused = second
        .call_err(method::EDIT_INSERT_SHAPE, draw(doc_id, 0))
        .await;
    assert_eq!(refused["code"], ErrorCode::PermissionDenied.code());
    second.unlock(doc_id, "权限").await.unwrap();
    second
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    second.close(doc_id).await;
    let doc = second.open_encrypted(&file, None).await;
    assert_eq!(
        permissions_of(&doc),
        permissions_json(false, false, false, "none")
    );
    drop(second);
}

/// 别的文件的权限：不许复制的不能插进来、不能当套打底图（只看一眼底图可以），不许修改但许可复制的可以。
/// 另存为模板写出来的照旧加密、权限不变。
#[tokio::test]
async fn pages_are_only_taken_from_documents_that_may_be_copied() {
    let dir = permission_dir("sources");
    let locked = dir.join("不许复制.pdf");
    write_encrypted(
        &locked,
        Encrypted::new(Handler::Rc4_128, "", "owner", NO_COPY),
    );
    let readonly = dir.join("不许修改.pdf");
    write_encrypted(
        &readonly,
        Encrypted::new(Handler::Aes256, "", "owner", NO_MODIFY_OR_ASSEMBLE),
    );
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let blank = dir.join("空白.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": blank, "width": 200, "height": 200 }),
        )
        .await;
    let target = engine.open_encrypted(&blank, None).await["docId"]
        .as_u64()
        .unwrap();
    let insert = |source: &std::path::Path, version: u64| {
        json!({
            "docId": target, "baseVersion": version, "at": 1,
            "source": { "file": { "path": source } },
        })
    };
    let refused = engine
        .call_err(method::PAGE_INSERT, insert(&locked, 0))
        .await;
    assert_eq!(
        refused["code"],
        ErrorCode::PermissionDenied.code(),
        "{refused}"
    );
    engine.edit(method::PAGE_INSERT, insert(&readonly, 0)).await;

    // 底图看得到，做不成新文档
    engine
        .call(
            method::OVERLAY_BASE_PAGE,
            json!({ "path": locked, "page": 0, "maxSide": 200 }),
        )
        .await;
    let made = dir.join("套打.pdf");
    let overlay = |source: &std::path::Path| {
        json!({
            "path": made, "source": source, "page": 0, "crop": [0, 0, 200, 200], "scale": 1,
        })
    };
    let refused = engine
        .call_err(method::DOC_CREATE_OVERLAY, overlay(&locked))
        .await;
    assert_eq!(
        refused["code"],
        ErrorCode::PermissionDenied.code(),
        "{refused}"
    );
    assert!(!made.exists());
    engine
        .call(method::DOC_CREATE_OVERLAY, overlay(&readonly))
        .await;
    let doc = engine.open_encrypted(&made, None).await;
    assert_eq!(permissions_of(&doc), Value::Null, "套打文档是新的：{doc}");

    let restricted = engine.open_encrypted(&readonly, None).await;
    let template = dir.join("模板.pdf");
    engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": restricted["docId"], "path": template }),
        )
        .await;
    let bytes = std::fs::read(&template).unwrap();
    assert!(bytes.windows(8).any(|w| w == b"/Encrypt"), "模板照样加密");
    let doc = engine.open_encrypted(&template, None).await;
    assert_eq!(permissions_of(&doc), permissions_of(&restricted), "{doc}");
    drop(engine);
}

/// 插页的源文件不许复制时话里说清是哪一份；不带 `data.need`：界面看到它会给当前文档弹权限密码框。
#[tokio::test]
async fn a_protected_insert_source_is_named_and_asks_for_no_password() {
    let dir = permission_dir("named-source");
    let locked = dir.join("托书.pdf");
    write_encrypted(
        &locked,
        Encrypted::new(Handler::Aes128, "", "owner", NO_COPY),
    );
    let blank = dir.join("空白.pdf");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": blank, "width": 200, "height": 200 }),
        )
        .await;
    let target = engine.open_encrypted(&blank, None).await["docId"].clone();
    let refused = engine
        .call_err(
            method::PAGE_INSERT,
            json!({
                "docId": target, "baseVersion": 0, "at": 1,
                "source": { "file": { "path": locked } },
            }),
        )
        .await;
    assert_eq!(
        refused["code"],
        ErrorCode::PermissionDenied.code(),
        "{refused}"
    );
    assert_eq!(refused["message"], "作者不允许复制“托书.pdf”的内容");
    assert!(refused.get("data").is_none(), "{refused}");
    drop(engine);
}

/// 套打底图不许复制时同样说是哪一份、不带 `data.need`。
#[tokio::test]
async fn a_protected_overlay_base_is_named_and_asks_for_no_password() {
    let dir = permission_dir("named-base");
    let locked = dir.join("提单.pdf");
    write_encrypted(
        &locked,
        Encrypted::new(Handler::Rc4_40, "", "owner", NO_COPY),
    );
    let made = dir.join("套打.pdf");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let refused = engine
        .call_err(
            method::DOC_CREATE_OVERLAY,
            json!({
                "path": made, "source": locked,
                "page": 0, "crop": [0, 0, 200, 200], "scale": 1,
            }),
        )
        .await;
    assert_eq!(
        refused["code"],
        ErrorCode::PermissionDenied.code(),
        "{refused}"
    );
    assert_eq!(refused["message"], "作者不允许复制“提单.pdf”的内容");
    assert!(refused.get("data").is_none(), "{refused}");
    assert!(!made.exists());
    drop(engine);
}

/// `template.inspect`：磁盘上的文件看到的和存模板返回的、真打开的一样；`docId` 看的是现在的样子（没存的也算）；
/// 不记进开着的文档，不改文件。
#[tokio::test]
async fn template_inspect_describes_files_and_open_documents() {
    let dir = permission_dir("inspect");
    let file = dir.join("单证.pdf");
    std::fs::copy(sample("struct-page-rotate.pdf"), &file).unwrap();
    let path = file.to_string_lossy().into_owned();
    let before = std::fs::read(&file).unwrap();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let inspected = engine
        .call(method::TEMPLATE_INSPECT, json!({ "path": path }))
        .await;
    assert_eq!(inspected["pageCount"], 3, "{inspected}");
    assert_eq!(inspected["overlay"], false);
    assert!(inspected["thumbnail"].is_string(), "{inspected}");

    // 看过不算打开：接着打开的是第一份
    let doc_id = open_path(&mut engine, &path).await;
    assert_eq!(doc_id, 1);
    let exported = engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": doc_id, "path": dir.join("模板.pdf") }),
        )
        .await;
    assert_eq!(inspected, exported, "和存成模板时看到的不一样");

    // 插一页空白页在最前面、不存盘：按文档看是四页，按文件看还是三页
    engine
        .edit(
            method::PAGE_INSERT,
            json!({
                "docId": doc_id, "baseVersion": 0, "at": 0,
                "source": { "blank": { "width": 400, "height": 300 } },
            }),
        )
        .await;
    let current = engine
        .call(method::TEMPLATE_INSPECT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(
        (
            &current["pageCount"],
            &current["pageWidth"],
            &current["pageHeight"]
        ),
        (&json!(4), &json!(400.0), &json!(300.0)),
        "{current}"
    );
    assert_ne!(current["thumbnail"], inspected["thumbnail"]);
    let on_disk = engine
        .call(method::TEMPLATE_INSPECT, json!({ "path": path }))
        .await;
    assert_eq!(on_disk, inspected);
    assert_eq!(std::fs::read(&file).unwrap(), before, "看一下不能改文件");

    // 套打文档：两种看法都认得底图
    let overlay = dir.join("套打.pdf");
    engine
        .call(
            method::DOC_CREATE_OVERLAY,
            json!({
                "path": overlay, "source": sample("struct-page-rotate.pdf"), "page": 0,
                "crop": [0, 0, 100, 100], "scale": 1,
            }),
        )
        .await;
    let seen = engine
        .call(method::TEMPLATE_INSPECT, json!({ "path": overlay }))
        .await;
    assert_eq!(seen["overlay"], true, "{seen}");
    let overlay_id = open_path(&mut engine, &overlay.to_string_lossy()).await;
    let seen = engine
        .call(method::TEMPLATE_INSPECT, json!({ "docId": overlay_id }))
        .await;
    assert_eq!(seen["overlay"], true, "{seen}");

    // 签了名的不能完整重写，按文档看照样行
    let signed = dir.join("合同.pdf");
    std::fs::write(&signed, signed_pdf()).unwrap();
    let signed_id = open_path(&mut engine, &signed.to_string_lossy()).await;
    let seen = engine
        .call(method::TEMPLATE_INSPECT, json!({ "docId": signed_id }))
        .await;
    assert_eq!(
        (&seen["pageCount"], &seen["overlay"]),
        (&json!(1), &json!(false)),
        "{seen}"
    );
    drop(engine);
}

/// `template.inspect` 的报错和 `doc.open` 一样；`path`、`docId` 要给一个、只能给一个。只限制了权限、打开不要密码的
/// 照常看得到。
#[tokio::test]
async fn template_inspect_reports_the_same_errors_as_opening() {
    let dir = permission_dir("inspect-errors");
    let locked = dir.join("加密.pdf");
    write_encrypted(
        &locked,
        Encrypted::new(Handler::Rc4_128, "open", "owner", -4),
    );
    let restricted = dir.join("限制.pdf");
    write_encrypted(
        &restricted,
        Encrypted::new(Handler::Rc4_128, "", "owner", NO_COPY),
    );
    let broken = dir.join("坏的.pdf");
    std::fs::write(&broken, b"not a pdf at all").unwrap();

    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for (params, code) in [
        (json!({}), ErrorCode::InvalidArgument),
        (
            json!({ "path": broken, "docId": 1 }),
            ErrorCode::InvalidArgument,
        ),
        (json!({ "docId": 9 }), ErrorCode::InvalidArgument),
        (
            json!({ "path": dir.join("没有.pdf") }),
            ErrorCode::FileNotFound,
        ),
        (json!({ "path": broken }), ErrorCode::FileDamaged),
        (json!({ "path": locked }), ErrorCode::PasswordRequired),
    ] {
        let refused = engine
            .call_err(method::TEMPLATE_INSPECT, params.clone())
            .await;
        assert_eq!(refused["code"], code.code(), "{params}: {refused}");
    }
    let seen = engine
        .call(method::TEMPLATE_INSPECT, json!({ "path": restricted }))
        .await;
    assert_eq!(seen["pageCount"], 1, "{seen}");
    drop(engine);
}

/// 一页 200 × 200、带表单域的 PDF：左上角红块是页面内容；域从左到右：有黑色外观的、隐藏的；下面是没有外观的文本域
///（值 HELLO）。
fn form_fields_pdf() -> Vec<u8> {
    let stream = |dict: &str, data: &str| {
        format!(
            "<< {dict} /Length {} >>\nstream\n{data}\nendstream",
            data.len()
        )
    };
    let widget = |rect: &str, flags: u32, name: &str| {
        format!(
            "<< /Type /Annot /Subtype /Widget /FT /Btn /T ({name}) /Rect [{rect}] /F {flags} /V /Yes /AS /Yes \
             /AP << /N << /Yes 8 0 R >> >> >>"
        )
    };
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R 6 0 R 7 0 R] /DA (/Helv 0 Tf 0 g) \
         /DR << /Font << /Helv 9 0 R >> >> >> >>"
            .to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Resources << >> /Contents 4 0 R \
         /Annots [5 0 R 6 0 R 7 0 R] >>"
            .to_owned(),
        stream("", "1 0 0 rg 10 150 30 30 re f"),
        widget("50 150 80 180", 4, "a"),
        "<< /Type /Annot /Subtype /Widget /FT /Tx /T (b) /Rect [10 90 190 120] /F 4 /V (HELLO) \
         /DA (/Helv 18 Tf 0 g) >>"
            .to_owned(),
        widget("130 150 160 180", 6, "c"),
        stream("/Type /XObject /Subtype /Form /BBox [0 0 30 30]", "0 g 0 0 30 30 re f"),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let objects: Vec<&[u8]> = objects.iter().map(String::as_bytes).collect();
    classic_pdf(&objects, "")
}

const FIELD_BLACK: [u8; 4] = [0, 0, 0, 255];
const PAPER_WHITE: [u8; 4] = [255, 255, 255, 255];
/// [`form_fields_pdf`] 在 1 倍缩放下的几个点。
const CONTENT_AT: (usize, usize) = (25, 35);
const FIELD_AT: (usize, usize) = (65, 35);
const HIDDEN_FIELD_AT: (usize, usize) = (145, 35);

/// 瓦片里文本域那一块有多少个深色像素。
fn text_field_ink(tile: &[u8]) -> usize {
    (80..110)
        .flat_map(|y| (10..190).map(move |x| (x, y)))
        .filter(|&at| pixel_at(tile, at)[0] < 128)
        .count()
}

/// Base64 的 PNG 读成 RGBA。
fn decode_rgba_png(text: &str) -> (u32, u32, Vec<u8>) {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let bytes = STANDARD.decode(text).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut data = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut data).unwrap();
    data.truncate(frame.buffer_size());
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    (frame.width, frame.height, data)
}

/// 屏幕上画表单域（《接口协议》12.3）：瓦片、缩略图、吸色、模板预览看得到填好的域，隐藏的看不到，单独画对象的层里没有；
/// 版本号不变；提取出的页带着照值生成好的外观。
#[tokio::test]
async fn form_fields_are_shown_on_the_canvas_thumbnails_and_in_extracted_pages() {
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    let dir = TempDir::new("forms-e2e");
    let file = dir.join("表单.pdf");
    std::fs::write(&file, form_fields_pdf()).unwrap();
    let region = shm::open(&engine.session).unwrap();
    let doc_id = open_path(&mut engine, &file.to_string_lossy()).await;

    let tile = page_tile(&mut engine, &region, doc_id).await;
    assert_pixel(&tile, FIELD_AT, FIELD_BLACK, "有外观的域");
    assert_pixel(&tile, HIDDEN_FIELD_AT, PAPER_WHITE, "隐藏的域");
    assert_pixel(&tile, CONTENT_AT, [0, 0, 255, 255], "页面内容");
    assert!(text_field_ink(&tile) > 50, "没有外观的文本域照值画出来");

    // 拖动预览用的分层：底图带表单域，单独的对象层不带
    let content = engine.objects(doc_id).await[0]["id"].as_u64().unwrap();
    for (mode, expected) in [("without", FIELD_BLACK), ("only", NOTHING)] {
        let layer = json!({ "mode": mode, "objectIds": [content] });
        let (_, ready) = engine
            .render_tile_of(doc_id, 1.0, (0, 0), Some(layer))
            .await;
        let slot = u32::try_from(ready["slot"].as_u64().unwrap()).unwrap();
        let generation = u32::try_from(ready["generation"].as_u64().unwrap()).unwrap();
        let tile = region.read_tile(slot, generation).unwrap();
        assert_pixel(&tile, FIELD_AT, expected, mode);
    }

    let thumbnail = engine
        .call(
            method::RENDER_THUMBNAIL,
            json!({ "docId": doc_id, "pageId": 0, "width": 200, "height": 200 }),
        )
        .await;
    let preview = engine
        .call(method::TEMPLATE_INSPECT, json!({ "docId": doc_id }))
        .await;
    for (png, scale) in [
        (&thumbnail["png"], 1.0),
        (&preview["thumbnail"], 192.0 / 200.0),
    ] {
        let (width, _, rgba) = decode_rgba_png(png.as_str().unwrap());
        let at = |(x, y): (usize, usize)| {
            let (x, y) = ((x as f64 * scale) as usize, (y as f64 * scale) as usize);
            let at = (y * width as usize + x) * 4;
            [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
        };
        assert_eq!(at(FIELD_AT), FIELD_BLACK);
        assert_eq!(at(HIDDEN_FIELD_AT), PAPER_WHITE);
    }

    let picked = engine
        .call(
            method::COLOR_PICK,
            json!({ "docId": doc_id, "pageId": 0, "point": [65, 165], "scale": 2 }),
        )
        .await;
    assert_eq!(picked["source"], "pixel", "{picked}");
    assert_eq!(picked["swatch"]["rgb"], json!([0, 0, 0]), "{picked}");

    let snapshot = engine
        .call(method::DOC_SNAPSHOT, json!({ "docId": doc_id }))
        .await;
    assert_eq!(snapshot["version"], 0);

    // 提取（导出图片用的快照也是这样取的）：缺的外观生成好带出去
    let extracted = dir.join("提取.pdf");
    engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [0], "path": extracted }),
        )
        .await;
    let extracted_id = open_path(&mut engine, &extracted.to_string_lossy()).await;
    let tile = page_tile(&mut engine, &region, extracted_id).await;
    assert_pixel(&tile, FIELD_AT, FIELD_BLACK, "提取出来的有外观的域");
    assert!(
        text_field_ink(&tile) > 50,
        "提取出来的文本域带着生成好的外观"
    );
}

// ---- 设为不打印（方案 10.6）：每一条写文件的路 ----

/// 会把打开着的文档写进文件的方法，下面一条不落地走一遍。
const WRITING_METHODS: [&str; 6] = [
    method::DOC_SAVE,
    method::DOC_WRITE_COPY,
    method::DOC_EXPORT_TEMPLATE,
    method::PAGE_EXTRACT,
    method::PAGE_INSERT,
    method::BATCH_PREPARE,
];

/// 别的方法：不写文档内容；或者写的是和打开着的文档无关的新文件（新建、套打底图、校准页）、画面和原图。
const OTHER_METHODS: &str = "session.hello session.ping session.shutdown session.configure doc.open \
    doc.createBlank doc.createBuiltin template.builtins template.inspect overlay.basePage \
    doc.createOverlay doc.close doc.unlock doc.snapshot obj.list obj.hitTest obj.get obj.imageCrop \
    obj.imageSource obj.exportImage text.line text.checkText text.checkNumbers edit.transform \
    edit.transformEach \
    edit.setText edit.setTextFont edit.setStyle font.system font.document color.document \
    color.objects color.pick color.show edit.zOrder edit.delete clipboard.copy edit.paste \
    edit.duplicate edit.group edit.ungroup edit.regroup edit.setMeta edit.explodeForm edit.cropImage \
    edit.setClip edit.replaceImage edit.insertShape page.rotate page.deskew page.setCropBox \
    page.delete page.move history.undo history.redo history.list history.jump comp.place \
    comp.placeImage comp.placeSeamSeal comp.update comp.setField comp.setTabOrder comp.dissolve \
    barcode.read fidelity.check batch.check split.detect print.preview print.check \
    print.calibration ocr.page ocr.applyLayer ocr.pageKinds ocr.clearCache ocr.applyLayers \
    render.tiles render.cancel render.thumbnail render.region tile.fetch bench.echo \
    bench.roundtrip bench.engine bench.stall";

/// 任务进程做的事，每一种读的都是引擎写出的文件，下面都要走到。加了新的种类这里编译不过。
fn job_kind(spec: &Value) -> &'static str {
    match serde_json::from_value::<JobSpec>(spec.clone()).unwrap() {
        JobSpec::BatchSerial { .. } => "batchSerial",
        JobSpec::SplitGrid { .. } => "splitGrid",
        JobSpec::Print { .. } => "print",
        JobSpec::ExportImages { .. } => "exportImages",
        JobSpec::Optimize { .. } => "optimize",
    }
}

/// 画面上出现过的颜色。
type Inks = std::collections::BTreeSet<&'static str>;

fn inks(list: &[&'static str]) -> Inks {
    list.iter().copied().collect()
}

/// 各种颜色的像素要有几个以上才算（抗锯齿的边不算）。
fn inks_of(pixels: impl Iterator<Item = [u8; 3]>) -> Inks {
    let mut count = std::collections::BTreeMap::new();
    for [r, g, b] in pixels {
        let ink = match (r, g, b) {
            (..70, ..70, ..70) => "black",
            (181.., ..90, ..90) => "red",
            (181.., ..90, 181..) => "magenta",
            (..90, ..90, 181..) => "blue",
            (..90, 90.., ..90) => "green",
            _ => continue,
        };
        *count.entry(ink).or_insert(0) += 1;
    }
    count
        .into_iter()
        .filter(|&(_, n)| n > 4)
        .map(|(ink, _)| ink)
        .collect()
}

/// 这个测试进程里画 PDF 一次一个（PDFium 不能几个线程同时用）。
static PDFIUM: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 用 PDFium 画一份写出来的文件的每一页：`(按屏幕画的颜色, 按打印画的颜色)`。还没写完、打不开时是 `None`。
fn rendered(path: &std::path::Path, password: Option<&str>) -> Option<Vec<(Inks, Inks)>> {
    let _guard = PDFIUM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let lib = Library::init().unwrap();
    let document = Document::load_file(&lib, path, password).ok()?;
    let mut pages = Vec::new();
    for index in 0..document.page_count() {
        let page = document.load_page(index).ok()?;
        let draw = |flags| {
            let bitmap = page
                .render(RenderOptions {
                    flags,
                    ..RenderOptions::dpi(72.0)
                })
                .unwrap();
            inks_of((0..bitmap.height()).flat_map(|y| {
                let bitmap = &bitmap;
                (0..bitmap.width()).map(move |x| {
                    let [b, g, r, _] = bitmap.pixel(x, y);
                    [r, g, b]
                })
            }))
        };
        pages.push((draw(RenderFlags::NONE), draw(RenderFlags::PRINTING)));
    }
    Some(pages)
}

#[track_caller]
fn assert_pages(
    path: &std::path::Path,
    expected: &[(&[&'static str], &[&'static str])],
    what: &str,
) {
    let expected: Vec<(Inks, Inks)> = expected
        .iter()
        .map(|(shown, printed)| (inks(shown), inks(printed)))
        .collect();
    let actual = rendered(path, None).unwrap_or_else(|| panic!("{what}：打不开 {path:?}"));
    assert_eq!(actual, expected, "{what}");
}

/// 别的阅读器也照样不打：不打印的图层在文档目录里登记了一次，打印事件里列着它。
#[track_caller]
fn assert_layer_registered(path: &std::path::Path, what: &str) {
    let pdf = PdfDocument::load(std::fs::read(path).unwrap()).unwrap();
    let dict = |value: Option<&PdfObject>| {
        pdf.resolve(value)
            .and_then(|object| object.as_dict().cloned())
            .unwrap_or_default()
    };
    let array = |value: Option<&PdfObject>| match pdf.resolve(value) {
        Some(PdfObject::Array(items)) => items,
        _ => Vec::new(),
    };
    let properties = dict(pdf.root().unwrap().get(b"OCProperties"));
    let ours: Vec<PdfObject> = array(properties.get(b"OCGs"))
        .into_iter()
        .filter(|group| dict(Some(group)).get(b"MagPDFNoPrint").is_some())
        .collect();
    assert_eq!(ours.len(), 1, "{what}：图层登记一次");
    let listed = array(dict(properties.get(b"D")).get(b"AS"))
        .iter()
        .any(|rule| {
            let rule = dict(Some(rule));
            rule.get(b"Event").and_then(PdfObject::as_name) == Some(b"Print")
                && array(rule.get(b"OCGs")).contains(&ours[0])
        });
    assert!(listed, "{what}：打印事件里要列着图层");
}

/// 第一页：屏幕上红、蓝、品红（序号组件），打印时只有蓝。
const FIRST: (&[&str], &[&str]) = (&["blue", "magenta", "red"], &["blue"]);
/// 第二页：屏幕上绿和条码的黑，打印时什么都没有。
const SECOND: (&[&str], &[&str]) = (&["black", "green"], &[]);

fn no_print_flags(objects: &Value) -> Vec<bool> {
    objects
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["noPrint"] == true)
        .collect()
}

/// 预览图上出现过的颜色。
async fn preview_inks(engine: &mut Engine, doc_id: u64, page: u64) -> Inks {
    let mut params = preview_params(doc_id);
    params["pageId"] = json!(page);
    params["paper"] = json!([200, 200]);
    params["printable"] = json!([0, 0, 200, 200]);
    params["width"] = json!(200);
    let image = preview_image(&engine.call(method::PRINT_PREVIEW, params).await);
    inks_of(image.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]))
}

async fn barcodes_checked(engine: &mut Engine, doc_id: u64, page: u64) -> usize {
    let mut params = check_params_on(doc_id, [595.28, 841.89], [14.17, 14.17, 581.11, 827.72]);
    params["pageId"] = json!(page);
    let checked = engine.call(method::PRINT_CHECK, params).await;
    checked["barcodes"].as_array().unwrap().len()
}

/// 设为不打印的对象：画布照常；打印预览、打印检查跳过；每一条写文件的路写出来的东西，按打印画都没有它们、按屏幕画
/// 都有（导出为图片照屏幕画）。重开以后认得出，不会套两层。
#[tokio::test]
async fn objects_set_not_to_print_are_left_off_paper_by_every_path_that_writes_a_file() {
    // 每个方法要么在写文件的那一组、要么在别的那一组；新加的方法不归类，这里就过不了
    let others: Vec<&str> = OTHER_METHODS.split_whitespace().collect();
    for (_, name) in method::ALL {
        assert!(
            WRITING_METHODS.contains(name) != others.contains(name),
            "{name}：新方法要归到写文件的或别的那一组，写文件的还要在这里验"
        );
    }
    for name in WRITING_METHODS.iter().chain(&others) {
        assert!(method::ALL.iter().any(|(_, known)| known == name), "{name}");
    }
    let mut verified = std::collections::BTreeSet::new();
    let mut jobs = std::collections::BTreeSet::new();

    let dir = TempDir::new("noprint-e2e");
    let source = write_pages_pdf(
        &dir,
        "原稿.pdf",
        &[
            (
                "[0 0 200 200]",
                "1 0 0 rg 10 10 50 50 re f 0 0 1 rg 100 10 50 50 re f",
            ),
            ("[0 0 200 200]", "0 0.5 0 rg 10 10 50 50 re f"),
        ],
        None,
    );
    let recovery = dir.join("session.json");
    let mut engine = Engine::start_with(
        Some(recovery.clone()),
        &[("MAGPDF_RECOVERY_INTERVAL_MS", "200")],
    )
    .await;
    engine.hello().await;
    let doc_id = open_path(&mut engine, &source).await;
    let (mut version, _) = engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": 0, "pageId": 0, "type": "serial",
                "params": { "content": "{n}{n}{n}", "color": "#FF00FF" }, "at": [20, 20],
            }),
        )
        .await;
    (version, _) = engine
        .edit(
            method::COMP_PLACE,
            json!({
                "docId": doc_id, "baseVersion": version, "pageId": 1, "type": "code128",
                "params": { "content": "NP1" }, "at": [20, 20],
            }),
        )
        .await;
    assert_eq!(barcodes_checked(&mut engine, doc_id, 1).await, 1);
    assert_eq!(
        preview_inks(&mut engine, doc_id, 0).await,
        inks(&["blue", "magenta", "red"])
    );

    let ids = |objects: &Value| -> Vec<u64> {
        objects
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_u64().unwrap())
            .collect()
    };
    let refused = engine
        .call_err(
            method::EDIT_SET_META,
            json!({ "docId": doc_id, "baseVersion": version, "group": "g", "noPrint": true }),
        )
        .await;
    assert_eq!(
        refused["code"],
        ErrorCode::InvalidArgument.code(),
        "{refused}"
    );
    for (page, picked) in [(0, vec![0, 2]), (1, vec![0, 1])] {
        let listed = engine
            .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": page }))
            .await;
        let all = ids(&listed);
        let picked: Vec<u64> = picked.into_iter().map(|at| all[at]).collect();
        (version, _) = engine
            .edit(
                method::EDIT_SET_META,
                json!({ "docId": doc_id, "baseVersion": version, "ids": picked, "noPrint": true }),
            )
            .await;
    }
    let first = engine
        .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 0 }))
        .await;
    assert_eq!(no_print_flags(&first), [true, false, true], "{first}");
    assert!(
        first
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o.get("layer").is_none())
    );

    // 屏幕之外：预览、打印检查跳过
    assert_eq!(preview_inks(&mut engine, doc_id, 0).await, inks(&["blue"]));
    assert_eq!(preview_inks(&mut engine, doc_id, 1).await, inks(&[]));
    assert_eq!(barcodes_checked(&mut engine, doc_id, 1).await, 0);

    // 自动备份（恢复文件）
    let expected: Vec<(Inks, Inks)> = [FIRST, SECOND]
        .map(|(shown, printed)| (inks(shown), inks(printed)))
        .into();
    let started = Instant::now();
    loop {
        let state = engine.recovery_state();
        if let Some(file) = state["docs"][0]["snapshot"].as_str()
            && rendered(std::path::Path::new(file), None).as_ref() == Some(&expected)
        {
            break;
        }
        assert!(
            started.elapsed() < STEP_TIMEOUT,
            "自动备份里没带上：{state}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 另存一份、优化保存
    let copy = dir.join("副本.pdf");
    engine
        .call(
            method::DOC_WRITE_COPY,
            json!({ "docId": doc_id, "path": copy }),
        )
        .await;
    assert_pages(&copy, &[FIRST, SECOND], "doc.writeCopy");
    assert_layer_registered(&copy, "doc.writeCopy");
    verified.insert(method::DOC_WRITE_COPY);
    let optimized = dir.join("优化.pdf");
    let spec = json!({ "kind": "optimize", "source": copy, "file": optimized });
    jobs.insert(job_kind(&spec));
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    assert_pages(&optimized, &[FIRST, SECOND], "优化保存");
    let reopened = open_path(&mut engine, &optimized.to_string_lossy()).await;
    let again = engine
        .call(method::OBJ_LIST, json!({ "docId": reopened, "pageId": 0 }))
        .await;
    assert_eq!(no_print_flags(&again), [true, false, true], "{again}");
    engine
        .call(method::DOC_SAVE, json!({ "docId": reopened }))
        .await;
    assert_pages(&optimized, &[FIRST, SECOND], "优化过的重开再保存");
    assert_layer_registered(&optimized, "优化过的重开再保存");
    engine.close(reopened).await;

    // 存储为模板
    let template = dir.join("模板.pdf");
    engine
        .call(
            method::DOC_EXPORT_TEMPLATE,
            json!({ "docId": doc_id, "path": template }),
        )
        .await;
    assert_pages(&template, &[FIRST, SECOND], "doc.exportTemplate");
    assert_layer_registered(&template, "doc.exportTemplate");
    verified.insert(method::DOC_EXPORT_TEMPLATE);

    // 提取页面（打印、导出、拆分的快照也是它写的）
    let extracted = dir.join("提取.pdf");
    engine
        .call(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": [1, 0], "path": extracted }),
        )
        .await;
    assert_pages(&extracted, &[SECOND, FIRST], "page.extract");
    assert_layer_registered(&extracted, "page.extract");
    verified.insert(method::PAGE_EXTRACT);

    // 批量生成
    let batch_source = dir.join("批量源.pdf");
    let prepared = engine
        .call(
            method::BATCH_PREPARE,
            json!({ "docId": doc_id, "path": batch_source, "total": 2, "start": 1, "step": 1 }),
        )
        .await;
    assert_eq!(prepared["pages"], 2, "{prepared}");
    assert_pages(&batch_source, &[FIRST, SECOND], "batch.prepare");
    assert_layer_registered(&batch_source, "batch.prepare");
    verified.insert(method::BATCH_PREPARE);
    let generated = dir.join("批量.pdf");
    let spec = json!({
        "kind": "batchSerial", "source": batch_source, "output": generated,
        "total": 2, "start": 1, "step": 1,
    });
    jobs.insert(job_kind(&spec));
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    assert_pages(&generated, &[FIRST, SECOND, FIRST, SECOND], "批量生成");
    assert_layer_registered(&generated, "批量生成");

    // 拆分
    let split = dir.join("拆分.pdf");
    let spec = json!({
        "kind": "splitGrid", "source": extracted, "output": split, "cols": 1, "rows": 1,
        "margins": { "top": 0, "right": 0, "bottom": 0, "left": 0 }, "labelSize": null,
    });
    jobs.insert(job_kind(&spec));
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    assert_pages(&split, &[SECOND, FIRST], "拆分");
    assert_layer_registered(&split, "拆分");

    // 打印：打到文件的 Microsoft Print to PDF，打出来的就是纸上的样子
    let printed = dir.join("打印.pdf");
    let spec = json!({
        "kind": "print", "source": extracted, "settings": print_settings(PRINT_TO_PDF),
        "output": printed,
    });
    jobs.insert(job_kind(&spec));
    if let Some(_printing) = print_to_pdf().await {
        let (lines, success) = finish_job(start_job(&spec));
        assert!(success, "{lines:?}");
        let paper = wait_for_printed_pdf(&mut engine, &printed, 2).await;
        engine.close(paper).await;
        assert_pages(&printed, &[(&[], &[]), (FIRST.1, FIRST.1)], "打印");
    }

    // 导出为图片：照屏幕画，不打印的也在
    let files = [dir.join("第一张.png"), dir.join("第二张.png")];
    let spec = json!({
        "kind": "exportImages", "source": extracted, "files": files, "format": "png",
        "dpi": 72, "quality": 90, "backdrop": false,
    });
    jobs.insert(job_kind(&spec));
    let (lines, success) = finish_job(start_job(&spec));
    assert!(success, "{lines:?}");
    for (file, (shown, _)) in files.iter().zip([SECOND, FIRST]) {
        let image = image::open(file).unwrap().to_rgba8();
        let drawn = inks_of(image.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]));
        assert_eq!(drawn, inks(shown), "{file:?}");
    }

    // 保存（完整、增量）。增量保存之前先在重开的文档上再设一个
    engine
        .call(method::DOC_SAVE, json!({ "docId": doc_id }))
        .await;
    assert_pages(std::path::Path::new(&source), &[FIRST, SECOND], "doc.save");
    assert_layer_registered(std::path::Path::new(&source), "doc.save");
    verified.insert(method::DOC_SAVE);
    engine.close(doc_id).await;
    let doc_id = open_path(&mut engine, &source).await;
    let listed = engine
        .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 0 }))
        .await;
    assert_eq!(no_print_flags(&listed), [true, false, true], "{listed}");
    let blue = ids(&listed)[1];
    engine
        .edit(
            method::EDIT_SET_META,
            json!({ "docId": doc_id, "baseVersion": 0, "ids": [blue], "noPrint": true }),
        )
        .await;
    let saved = engine
        .call(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "mode": "incremental" }),
        )
        .await;
    assert_eq!(saved["mode"], "incremental", "{saved}");
    let hidden_first: (&[&str], &[&str]) = (FIRST.0, &[]);
    assert_pages(
        std::path::Path::new(&source),
        &[hidden_first, SECOND],
        "增量保存",
    );
    assert_layer_registered(std::path::Path::new(&source), "增量保存");

    // 插进别的文档
    let target = dir.join("目标.pdf");
    engine
        .call(
            method::DOC_CREATE_BLANK,
            json!({ "path": target, "width": 200.0, "height": 200.0 }),
        )
        .await;
    let target_id = open_path(&mut engine, &target.to_string_lossy()).await;
    engine
        .edit(
            method::PAGE_INSERT,
            json!({
                "docId": target_id, "baseVersion": 0, "at": 1,
                "source": { "file": { "path": source } },
            }),
        )
        .await;
    engine
        .call(method::DOC_SAVE, json!({ "docId": target_id }))
        .await;
    assert_pages(&target, &[(&[], &[]), hidden_first, SECOND], "page.insert");
    assert_layer_registered(&target, "page.insert");
    verified.insert(method::PAGE_INSERT);

    assert_eq!(verified, WRITING_METHODS.into_iter().collect());
    assert_eq!(
        jobs,
        std::collections::BTreeSet::from([
            "batchSerial",
            "splitGrid",
            "print",
            "exportImages",
            "optimize"
        ])
    );
}

/// 加了密的文件设为不打印：写出来照样加密，四种加密都试；打开密码、权限密码打开的都能改。
#[tokio::test]
async fn encrypted_documents_can_keep_objects_off_paper() {
    let dir = TempDir::new("noprint-encrypted-e2e");
    let mut engine = Engine::start(None).await;
    engine.hello().await;
    for handler in ALL_HANDLERS {
        let what = format!("{handler:?}");
        let file = dir.join(format!("{what}.pdf"));
        write_encrypted(&file, Encrypted::new(handler, "open", "owner", -4));
        let doc_id = engine.open_encrypted(&file, Some("open")).await["docId"]
            .as_u64()
            .unwrap();
        // 样本：蓝矩形、图片、一行字
        let listed = engine
            .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 0 }))
            .await;
        let rect = listed[0]["id"].as_u64().unwrap();
        engine
            .edit(
                method::EDIT_SET_META,
                json!({ "docId": doc_id, "baseVersion": 0, "ids": [rect], "noPrint": true }),
            )
            .await;
        engine
            .call(method::DOC_SAVE, json!({ "docId": doc_id }))
            .await;
        engine.close(doc_id).await;
        assert_encrypted_page(&file, [true, false, false], &what);

        // 用权限密码打开，再设文字，增量保存
        let doc_id = engine.open_encrypted(&file, Some("owner")).await["docId"]
            .as_u64()
            .unwrap();
        let listed = engine
            .call(method::OBJ_LIST, json!({ "docId": doc_id, "pageId": 0 }))
            .await;
        assert_eq!(no_print_flags(&listed), [true, false, false], "{what}");
        let text = listed[2]["id"].as_u64().unwrap();
        engine
            .edit(
                method::EDIT_SET_META,
                json!({ "docId": doc_id, "baseVersion": 0, "ids": [text], "noPrint": true }),
            )
            .await;
        engine
            .call(
                method::DOC_SAVE,
                json!({ "docId": doc_id, "mode": "incremental" }),
            )
            .await;
        engine.close(doc_id).await;
        assert_encrypted_page(&file, [true, false, true], &what);
    }
}

/// 加密样本的矩形、图片、文字三处：屏幕上都在；打印时 `hidden` 里的那几处是白的，别的照样在。
#[track_caller]
fn assert_encrypted_page(path: &std::path::Path, hidden: [bool; 3], what: &str) {
    let bytes = std::fs::read(path).unwrap();
    assert!(
        bytes.windows(8).any(|w| w == b"/Encrypt"),
        "{what}：要照样加密"
    );
    let _guard = PDFIUM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let lib = Library::init().unwrap();
    assert!(Document::load_file(&lib, path, None).is_err(), "{what}");
    let document = Document::load_file(&lib, path, Some("open")).unwrap();
    let page = document.load_page(0).unwrap();
    for (flags, printing) in [(RenderFlags::NONE, false), (RenderFlags::PRINTING, true)] {
        let bitmap = page
            .render(RenderOptions {
                flags,
                ..RenderOptions::dpi(72.0)
            })
            .unwrap();
        // 矩形中心、图片中心、文字那一行
        let rect = bitmap.pixel(50, 160);
        let image = bitmap.pixel(125, 75);
        let inked = (15..70)
            .flat_map(|x| (15..35).map(move |y| (x, y)))
            .filter(|&(x, y)| bitmap.pixel(x, y)[0] < 128)
            .count();
        let white = [255, 255, 255, 255];
        for (at, shows) in [rect != white, image != white, inked > 10]
            .into_iter()
            .enumerate()
        {
            let expected = !(printing && hidden[at]);
            assert_eq!(shows, expected, "{what} 第 {at} 处，打印 {printing}");
        }
    }
}
