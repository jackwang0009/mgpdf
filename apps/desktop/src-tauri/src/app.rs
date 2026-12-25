//! Tauri 外壳：窗口里用系统的 WebView2 跑界面，这里把界面和引擎接起来（方案 3.1；《接口协议》第 2、3 节）。
//!
//! 界面到主进程有四条路：
//! - 命令 `engine_request`：文档类请求原样转给引擎，不解析业务字段。`session.*`、`bench.*`、`tile.fetch`
//!   是主进程自己用的，`doc.open` 带着路径，都不让界面直接调。
//! - 命令 `template_list`、`store_template`、`create_document`：模板库和新建文档。内置模板（《货代业务规则》第 2 节）
//!   是编进引擎的定义，列表向引擎问（`template.builtins`），新建请引擎做到草稿路径（`doc.createBuiltin`），这两个
//!   方法只有主进程能调。
//! - 命令 `template_folders`、`template_folder_add`、`template_folder_remove`、`template_shared_list`、
//!   `template_preview`、`template_update`、`template_remove`、`template_edit`、`template_export`、
//!   `template_import`：模板管理和共享文件夹（[`crate::template_commands`]）。界面只给编号。凡是路径是模板的文档，
//!   交给界面的 `DocInfo` 带 `template`，我的模板的标题换成“名称.pdf”（[`crate::template_docs`]）；编辑模板时界面发的
//!   `doc.save` 由主进程经手。
//! - 命令 `open_document_dialog`：主进程弹“打开”对话框，用户选了文件就交给引擎打开。界面拿不到任意路径。
//! - 命令 `recent_documents`、`open_recent`、`recent_document_remove`、`recent_templates`：最近打开的文档、最近用过的
//!   模板（[`crate::recent`]）。打开、另存为成功、从模板新建成功时主进程记下来；界面只拿到编号、文件名和所在文件夹。
//! - 命令 `overlay_pick_base`、`overlay_base_page`、`overlay_create`：套打模板的底图（方案 10.6）。主进程弹对话框选底图
//!   文件（PDF 或图片），路径一直记在主进程手里；看别的页、做成套打草稿都是请引擎读这个文件（`overlay.basePage`、
//!   `doc.createOverlay`，这两个方法界面不能直接调）。
//! - 命令 `choose_save_path`、`save_to_chosen_path`：主进程弹“另存为”对话框，记下用户选的地方；界面做完存盘前
//!   要做的（保存时写入识别文字层）再让引擎存到那里。路径一直在主进程手里。界面经 `engine_request` 发的
//!   `doc.save` 只能存回打开的文件，带了路径就拒绝。
//! - 命令 `insert_pages_dialog`：主进程弹“插入页面”对话框，让引擎把用户选的文件里的页插进来。界面经
//!   `engine_request` 发的 `page.insert` 只能插空白页，带了文件就拒绝。
//! - 命令 `extract_pages_dialog`：主进程弹“提取页面”对话框，让引擎把选中的页存成用户选的新文件。`page.extract`
//!   总带着路径，界面不能直接调。
//! - 命令 `batch_serial`、`split_grid`、`cancel_job`：按序号批量生成、按网格拆分在任务进程里跑
//!   （[`crate::batch_job`]），结果作为新的草稿文档打开。`batch.prepare`、`page.extract` 要写文件，界面不能直接调；
//!   检查和预览用的 `batch.check`、`split.detect` 照常转发。
//! - 命令 `printers_list`、`printer_capabilities`、`printer_properties`、`print_preview`、`print_check`、
//!   `print_start`、`print_calibrate`、`printer_remember_offset`、`printer_memories`、`printer_forget`：打印
//!   （[`crate::printing`]）。打印机、驱动设置和“属性”对话框都是主进程问的，预览和打印前的条码检查请引擎做，打印在
//!   任务进程里做（进度、取消和别的任务一样）。`print.preview`、`print.check`、`print.calibration` 要的纸张（和可打印
//!   区域）是主进程问好的，界面不能直接调。后三个命令是记在 settings.json 里的每台打印机的偏移、纸张。
//! - 命令 `export_images`、`export_reveal`：导出为图片（[`crate::export`]）。存到哪里由主进程弹对话框问，画和写在
//!   任务进程里做；“打开所在文件夹”界面只给任务编号，路径一直在主进程手里（打印到文件做完的任务也用
//!   `export_reveal`）。
//! - 命令 `export_original`、`export_original_reveal`：导出原图（[`crate::original_image`]）。取文件里那张图本身，不改
//!   文档；存到哪里由主进程弹对话框问，读图、写文件请引擎做（`obj.imageSource`、`obj.exportImage`，这两个方法只有
//!   主进程能调）；“打开文件夹”界面只给主进程发的号。
//! - 命令 `choose_optimize_path`、`optimize_save`：优化保存（[`crate::optimize`]）。和另存为一样先选好地方、界面
//!   做完存盘前要做的（写识别文字层）再开始；请引擎写副本（`doc.writeCopy`，界面不能直接调），优化、自检在任务进程
//!   里做。
//! - 命令 `acknowledge_close_request`、`confirm_exit`：用户要关窗时主进程先不关，发 Tauri 事件
//!   [`CLOSE_REQUESTED_EVENT`] 让界面问要不要保存，界面同意了才关（[`on_window_event`]）。
//! - 命令 `settings_get`、`settings_set`：偏好设置（`%APPDATA%\MagPDF\settings.json`，[`crate::settings`]）。
//!   改了撤销步数、恢复文件间隔时主进程用 `session.configure` 告诉引擎；启动时也发一次。
//! - 命令 `shortcuts_export`、`shortcuts_import`：快捷键导出成文件、从文件读进来（[`crate::shortcuts_file`]）。文件由
//!   系统对话框选，界面给不了路径。
//! - 命令 `about_info`、`third_party_licenses`、`diagnostics_preview`、`diagnostics_export`、`reveal_diagnostics`、
//!   `log_ui_error`：“关于”对话框、导出诊断包、界面脚本错误进日志（[`crate::diagnostics`]）。诊断包的保存位置由主进程弹
//!   系统对话框拿，附上文档用文档编号，界面给不了任何路径。
//! - 命令 `open_manual`：帮助 >「用户手册」，用系统默认浏览器打开程序旁边的手册（[`crate::manual`]），界面不传路径。
//! - 命令 `builtin_font`：取一个内置字体文件（[`crate::builtin_fonts`]），界面用它显示字样；只认字体清单里的文件名。
//! - 命令 `open_documents`：主进程知道的、已经开着的文档（启动时命令行给的，或者界面重新加载之前打开的）。
//! - 命令 `recoverable_documents`、`recover_documents`：上次没有正常退出时开着的文档，界面问过用户之后重新打开
//!   （[`crate::leftover`]）。
//! - 命令 `pending_passwords`、`open_with_password`、`cancel_password`：有打开密码的文档（[`crate::password`]）。打开时
//!   碰到要密码的，主进程记下来发事件 [`PASSWORD_EVENT`]，界面问到密码、或者用户不开了，拿号回话。
//! - 自定义协议 `magpdf://tile/<槽位>/<代数>`：从共享内存取一块瓦片的 BGRA 像素（WebView2 里的地址是
//!   `http://magpdf.localhost/tile/<槽位>/<代数>`）。打开了 [`crate::shared_tiles`] 时改走命令
//!   `fetch_tile_shared`，像素放在 WebView2 的共享缓冲区里。
//! - 网页消息（字符串，内容是 `{"magpdfDroppedFiles": token}`，不是命令）：用户把 PDF 拖进窗口，页面把文件连同这条
//!   消息一起发给主进程，主进程取出文件的真实路径、交给引擎打开（[`crate::dropped_files`]）。拖到模板库对话框上的
//!   发 `{"magpdfDroppedTemplates": token}`，导进“我的模板”。
//!
//! 引擎重启以后文档编号重新分配：上面这些命令里，中间要等别的事（对话框、问打印机、界面写文字层）的，先认住文档、
//! 请引擎动手前核对，记着用户选好的地方时连文档一起记（[`crate::doc_pin`]），免得对着另一份文档做。
//!
//! 主进程到界面有四个 Tauri 事件。[`ENGINE_EVENT`]，载荷是 `{ method, params }`：引擎推送的事件原样转发
//! （打开了共享缓冲区时 `render.tileReady` 多带一个 `sharedBuffer`，见 [`push_tile`]）；
//! 引擎重启时主进程自己发 `engine.restarting`、`engine.restored`、`engine.failed`；任务进程的进度和结果也走它
//!（`job.progress`、`job.done`、`job.failed`）。`files-dropped`（[`crate::dropped_files`]）：拖进窗口的那些 PDF
//! 打开的结果。`templates-dropped`：拖到模板库对话框上的那些导入的结果。[`PASSWORD_EVENT`]，载荷是
//! `{ token, name }`：有一份文档等着输密码。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use magpdf_ipc::host::{EngineLaunch, HostError, HostEvent, Supervisor};
use magpdf_ipc::messages::{
    DocCreateBlankParams, DocCreateBuiltinParams, DocCreateOverlayParams, DocInfo, DocSaveResult,
    DocSaved, EngineFailed, EngineRestored, ErrorCode, ExportImagesParams, ExportImagesStarted,
    ExportOriginalParams, MAX_BLANK_PAGES, OptimizeStarted, OriginalExported, OverlayBase,
    OverlayBaseCut, OverlayBasePage, OverlayBasePageParams, PageExtractResult, PermissionNeed,
    PrintCalibrateParams, PrintCheck, PrintCheckParams, PrintPreview, PrintPreviewParams,
    PrintStartParams, PrinterCapabilities, PrinterCapabilitiesParams, PrinterInfo,
    PrinterOffsetParams, PrinterPropertiesParams, RpcError, SplitGridParams, event, method,
};
use magpdf_ipc::shm::ShmError;
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::http::{Method, Request, Response, StatusCode, header};
use tauri::{
    AppHandle, Emitter, Manager, RunEvent, State, UriSchemeContext, UriSchemeResponder,
    WebviewWindow, WindowEvent,
};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::batch_job::{self, Jobs};
use crate::builtin_fonts;
use crate::diagnostics;
use crate::doc_pin::{ChosenPaths, DocPin, Generation};
use crate::dropped_files;
use crate::export;
use crate::leftover::{self, Held, HeldList, Leftover, RecoverableDocument};
use crate::manual;
use crate::optimize;
use crate::original_image;
use crate::password::{PasswordRequest, Passwords, Secret};
use crate::printing::{self, PrintSpool};
use crate::recent::{self, Recent};
use crate::save_location::{document_file_name, document_stem, start_beside};
use crate::settings::{PrinterRecord, Settings, SettingsFile, SettingsPatch};
use crate::shared_templates;
use crate::shared_tiles::{self, FillError, SharedTile, SharedTiles};
use crate::shortcuts_file;
use crate::stamp_library::{self, StampLibrary};
use crate::template_cache::PreviewCache;
use crate::template_commands;
use crate::template_docs::{self, Stamp, Stamps, TemplateDoc, path_key};
use crate::template_library::{
    self, BUILTIN_PREFIX, BuiltinCache, TemplateEntry, TemplateLibrary, valid_builtin_id,
};
use crate::webview_env;
use crate::webview_keys;

/// 界面收引擎事件用的 Tauri 事件名。Tauri 的事件名里不能有点号，所以协议里的事件名放在载荷的 `method` 里。
pub(crate) const ENGINE_EVENT: &str = "engine-event";

/// 用户要关窗时发给界面的 Tauri 事件（[`on_window_event`]）。
const CLOSE_REQUESTED_EVENT: &str = "close-requested";

/// 有文档等着输打开密码时发给界面的 Tauri 事件（[`crate::password`]）。
const PASSWORD_EVENT: &str = "password-required";

/// 引擎重启后补开一份有密码的文档，连着试几次引擎都又没了就不试了。
const MAX_REOPEN_ATTEMPTS: u32 = 2;

/// 发出关窗请求之后等界面回应多久。
const CLOSE_ACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// 取瓦片的自定义协议名（《接口协议》3.3）。
const TILE_SCHEME: &str = "magpdf";

/// 主进程这一侧的状态，交给 Tauri 托管。
pub(crate) struct Shell {
    pub(crate) supervisor: Supervisor,
    /// 引擎里开着的文档。界面重新加载之后靠它把文档找回来；引擎重启之后换成新引擎恢复出来的那些。
    docs: Mutex<Vec<DocInfo>>,
    /// 允许读瓦片的页面来源（`scheme://host[:port]`）。
    origins: Vec<String>,
    /// 恢复文件，正常退出时删掉。
    recovery: PathBuf,
    pub(crate) templates: TemplateLibrary,
    /// 内置模板的列表，向引擎问到之后记在这里。
    builtin_templates: BuiltinCache,
    /// 取瓦片走 WebView2 共享缓冲区（[`crate::shared_tiles`]）；没打开这条路时为空。
    shared_tiles: Option<Arc<SharedTiles>>,
    /// 上次没有正常退出时留下的恢复文件（[`crate::leftover`]）。用户答复之后清空。
    leftover: Mutex<Leftover>,
    /// 界面同意关窗了（问过要不要保存，见 [`on_window_event`]）。
    exit_confirmed: AtomicBool,
    /// 界面收到了这一次的关窗请求。
    close_acknowledged: AtomicBool,
    /// 另存为时用户选好的地方，存的时候取走（[`choose_save_path`]）。
    chosen_paths: ChosenPaths,
    /// 优化保存选好的地方（[`choose_optimize_path`]），和另存为的分开记。
    pub(crate) optimize_paths: ChosenPaths,
    /// 引擎换过几回，认住文档用（[`Shell::pin`]）。
    generation: Generation,
    /// 导出原图写出过的文件（“打开文件夹”用），路径一直在主进程手里。
    pub(crate) originals: original_image::Written,
    /// 用户选的套打底图文件（[`overlay_pick_base`]），读得出来才记下。
    overlay_base: Mutex<Option<PathBuf>>,
    pub(crate) settings: SettingsFile,
    /// 日志和崩溃转储的目录（方案 13.4）；起任务进程时也告诉它们。
    pub(crate) log_dir: Option<PathBuf>,
    /// 最近一次导出的诊断包（“打开所在文件夹”用，路径一直在主进程手里）。
    pub(crate) last_diagnostics: Mutex<Option<PathBuf>>,
    /// 正在跑的任务进程（批量生成、拆分、打印）。
    pub(crate) jobs: Jobs,
    /// 打印、导出图片时放页面快照的临时目录（[`crate::printing`]）。
    pub(crate) print_spool: PrintSpool,
    /// 有打开密码的文档：等着输的，开着的记着的密码（[`crate::password`]）。
    passwords: Passwords,
    /// 崩溃恢复里要密码、还没打开的文档（[`crate::leftover`]）。
    held: HeldList,
    /// 共享模板的预览缓存。
    pub(crate) previews: PreviewCache,
    /// 开着的共享模板打开时的大小、修改时间。
    pub(crate) stamps: Stamps,
    /// 最近打开的文档、最近用过的模板（[`crate::recent`]）。
    pub(crate) recent: Recent,
    /// 改模板库、共享文件夹的事一次只做一件。
    pub(crate) template_changes: tokio::sync::Mutex<()>,
    /// 发事件用，窗口建好（`setup`）时记下。
    app: OnceLock<AppHandle>,
}

/// 打开一份文档的结果。
pub(crate) enum Opened {
    Document(DocInfo),
    /// 有打开密码：记进了等着输密码的队列，界面问到了再开。`held` 为假是崩溃恢复来的、恢复清单没写成：原来的
    /// 恢复文件要留着。
    NeedsPassword {
        held: bool,
    },
}

impl Opened {
    /// 打开了的文档；要密码的是 `None`（界面另外收到要密码的事件）。
    pub(crate) fn document(self) -> Option<DocInfo> {
        match self {
            Self::Document(info) => Some(info),
            Self::NeedsPassword { .. } => None,
        }
    }
}

impl Shell {
    /// 让引擎打开一份文档。同一个文件已经开着就直接返回它，不开第二份；有打开密码的记下来问界面。
    pub(crate) async fn open(&self, path: &Path) -> Result<Opened, RpcError> {
        self.open_from(path, None, None).await
    }

    /// 同上；`snapshot` 有值时读那份自动备份（上次没保存的修改），路径仍记作 `path`。`recovered` 是崩溃恢复来的
    /// 那条记录的时间（Unix 毫秒）。
    async fn open_from(
        &self,
        path: &Path,
        snapshot: Option<&Path>,
        recovered: Option<u64>,
    ) -> Result<Opened, RpcError> {
        match self.load(path, snapshot, None).await {
            Ok(info) => Ok(Opened::Document(info)),
            Err(error) if error.code == ErrorCode::PasswordRequired.code() => {
                Ok(self.ask_password(path, snapshot, recovered))
            }
            Err(error) => Err(error),
        }
    }

    /// 让引擎打开一份文档，记进开着的文档；同一个文件已经开着就直接返回它。有打开密码的要给 `password`，没给时
    /// 报 `E_PASSWORD_REQUIRED`。
    pub(crate) async fn load(
        &self,
        path: &Path,
        snapshot: Option<&Path>,
        password: Option<&Secret>,
    ) -> Result<DocInfo, RpcError> {
        self.note_path(path);
        if let Some(open) = self.find_open(path) {
            // 已经开着又打开一次，也提到最近打开的最前
            self.recent.add_document(&open);
            return Ok(open);
        }
        // 共享模板：读之前记下大小和修改时间。从自动备份打开的照原来记的（备份是按那时的内容改的）
        let stamp = match self.template_doc(path) {
            Some(TemplateDoc::Shared { .. })
                if snapshot.is_none() || self.stamps.get(path).is_none() =>
            {
                read_stamp(path).await
            }
            _ => None,
        };
        let draft = self.templates.is_draft_path(path);
        let info = self.request_open(path, snapshot, draft, password).await?;
        if let Ok(mut docs) = self.docs.lock() {
            docs.push(info.clone());
        }
        if let Some(stamp) = stamp {
            self.stamps.set(path, stamp);
        }
        // 打开成功记进最近打开的文档（草稿、模板不记）。引擎重启后接回来的走 `request_open`，不经过这里
        self.recent.add_document(&info);
        Ok(info)
    }

    /// 已经开着的那一份（Windows 的路径不分大小写，写法不同的也算同一个）。
    fn find_open(&self, path: &Path) -> Option<DocInfo> {
        let key = path_key(path);
        self.docs()
            .into_iter()
            .find(|doc| path_key(Path::new(&doc.path)) == key)
    }

    /// 这份文件是不是开着。
    pub(crate) fn is_open(&self, path: &Path) -> bool {
        self.find_open(path).is_some()
    }

    /// 登记成私密串：以后日志里出现这个路径、文件名都会被换掉（方案 13.4）。我的模板的文件都叫 `template.pdf`：只登记
    /// 整条路径和模板名，不然日志里凡是“template”都被换掉。
    pub(crate) fn note_path(&self, path: &Path) {
        match self.templates.template_at(path) {
            Some((_, name)) => {
                let scrubber = magpdf_diag::scrub::global();
                scrubber.add_secret(&path.to_string_lossy());
                scrubber.add_secret(&name);
            }
            None => magpdf_diag::scrub::note_private_path(path),
        }
    }

    /// 设置里的共享模板文件夹。
    pub(crate) fn template_folders(&self) -> Vec<PathBuf> {
        self.settings.template_folders()
    }

    /// `path` 这份文件是哪种模板（只比路径）。
    pub(crate) fn template_doc(&self, path: &Path) -> Option<TemplateDoc> {
        template_docs::recognize(&self.templates, &self.template_folders(), path)
    }

    /// 交给界面的每一份 `DocInfo` 都经过这里：是模板的填上 `template`，我的模板换掉标题（[`crate::template_docs`]）。
    fn label(&self, doc: &mut DocInfo) {
        let template = self.template_doc(Path::new(&doc.path));
        template_docs::label(doc, template);
    }

    /// 共享文件夹改过了：开着的文档是不是模板重新认一遍。
    pub(crate) fn relabel_all(&self) {
        let folders = self.template_folders();
        if let Ok(mut docs) = self.docs.lock() {
            for doc in docs.iter_mut() {
                let path = Path::new(&doc.path);
                let template = template_docs::recognize(&self.templates, &folders, path);
                template_docs::label(doc, template);
            }
        }
    }

    /// 我的模板在密码框、崩溃恢复清单里显示的名字；别的文件是 `None`。
    fn template_file_name(&self, path: &Path) -> Option<String> {
        self.templates
            .template_at(path)
            .map(|(_, name)| template_docs::file_title(&name))
    }

    /// 打开、存过的共享模板记下现在的大小、修改时间。
    pub(crate) async fn record_stamp(&self, path: &Path) {
        if let Some(stamp) = read_stamp(path).await {
            self.stamps.set(path, stamp);
        }
    }

    /// 只发 `doc.open`。
    async fn request_open(
        &self,
        path: &Path,
        snapshot: Option<&Path>,
        draft: bool,
        password: Option<&Secret>,
    ) -> Result<DocInfo, RpcError> {
        let mut params = json!({ "path": path.to_string_lossy() });
        if draft {
            params["draft"] = json!(true);
        }
        if let Some(snapshot) = snapshot {
            params["snapshot"] = json!(snapshot.to_string_lossy());
        }
        if let Some(password) = password {
            params["password"] = json!(password.expose());
        }
        let value = self.supervisor.request(method::DOC_OPEN, params).await?;
        let mut info: DocInfo = serde_json::from_value(value)
            .map_err(|e| ErrorCode::Internal.error_with(format!("doc.open 的返回值看不懂：{e}")))?;
        self.label(&mut info);
        Ok(info)
    }

    /// 有打开密码：记进队列、告诉界面。崩溃恢复来的、有备份或者是草稿的，另记进恢复清单，取消、退出也不删。
    fn ask_password(&self, path: &Path, snapshot: Option<&Path>, recovered: Option<u64>) -> Opened {
        let draft = self.templates.is_draft_path(path);
        let (waiting, mut request) = self.passwords.wait(path, snapshot, draft, recovered);
        if let Some(name) = self.template_file_name(path) {
            request.name = name;
        }
        let held = match waiting.recovered {
            Some(modified_ms) if waiting.snapshot.is_some() || waiting.draft => {
                self.hold(&waiting.path, waiting.snapshot.as_deref(), modified_ms)
            }
            _ => true,
        };
        self.announce(&request);
        Opened::NeedsPassword { held }
    }

    /// 记进恢复清单（[`HeldList`]）；写不成记日志，返回假。
    fn hold(&self, path: &Path, snapshot: Option<&Path>, modified_ms: u64) -> bool {
        let held = Held {
            path: path.to_owned(),
            snapshot: snapshot.map(Path::to_owned),
            modified_ms,
        };
        match self.held.hold(held) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("恢复清单没写成：{error}");
                false
            }
        }
    }

    /// 有文档等着输密码：告诉界面（号和文件名）。窗口还没建好时（命令行给的文档）不发，界面启动时自己来问
    ///（[`pending_passwords`]）。
    fn announce(&self, request: &PasswordRequest) {
        if let Some(app) = self.app.get()
            && let Err(error) = app.emit(PASSWORD_EVENT, request)
        {
            tracing::warn!("要密码的事件没有发到界面：{error}");
        }
    }

    /// 用用户输的密码打开等着的那一份（[`open_with_password`]）。
    async fn unlock(&self, token: u32, password: Secret) -> Result<DocInfo, RpcError> {
        // 一次一份：连着交两次不能开出两份；崩溃恢复还没做完时等它做完，备份才对得上
        let _one = self.passwords.opening.lock().await;
        let Some(waiting) = self.passwords.get(token) else {
            return Err(RpcError::new(
                ErrorCode::InvalidArgument,
                "这份文档已经不在等密码了",
            ));
        };
        // 别的路已经打开了它（比如另存到了这个文件上）：切过去就行，这个密码没验过，不记
        if let Some(open) = self.find_open(&waiting.path) {
            self.passwords.remove(token);
            self.recent.add_document(&open);
            return Ok(open);
        }
        // C 字符串里不能有 NUL，这样的密码一定不对
        if password.expose().contains('\0') {
            return Err(ErrorCode::PasswordWrong.error());
        }
        let snapshot = waiting.snapshot.as_deref();
        let (info, password) = match self.load(&waiting.path, snapshot, Some(&password)).await {
            Ok(info) => (info, password),
            Err(error) if error.code == ErrorCode::PasswordWrong.code() => {
                // 超长的密码按规范只用前面一截（[`Secret::truncated`]）
                let Some(short) = password.truncated() else {
                    return Err(error);
                };
                let info = self.load(&waiting.path, snapshot, Some(&short)).await?;
                (info, short)
            }
            Err(error) => return Err(error),
        };
        self.passwords.remember(info.doc_id, password);
        self.passwords.remove(token);
        if waiting.recovered.is_some()
            && let Err(error) = self.held.release(&waiting.path)
        {
            tracing::warn!("恢复清单没改成：{error}");
        }
        Ok(info)
    }

    /// 引擎重启之后（方案 9.3）：有打开密码的文档引擎按恢复文件开不出来，用记着的密码补开（有自动备份的读备份），
    /// 接在引擎开出来的那些后面；用权限密码解开过限制的，用记着的权限密码再解一次。补开、再解时引擎又没了返回
    /// `None`：等下一次 `engine.restored`。
    async fn reopen_protected(&self, mut restored: Vec<DocInfo>) -> Option<Vec<DocInfo>> {
        let _one = self.passwords.opening.lock().await;
        // 恢复文件里记着各份文档最新的自动备份
        let recorded = leftover::documents_in(&self.recovery);
        // 旧号、新号
        let mut moved = Vec::new();
        for old in self.docs() {
            if let Some(doc) = restored
                .iter()
                .find(|doc| doc.path.eq_ignore_ascii_case(&old.path))
            {
                moved.push((old.doc_id, doc.doc_id));
                continue;
            }
            let Some((password, attempt)) = self.passwords.retry(old.doc_id) else {
                continue;
            };
            let path = Path::new(&old.path);
            let snapshot = recorded
                .iter()
                .find(|(doc, _)| doc.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                .and_then(|(_, snapshot)| snapshot.as_deref())
                .filter(|file| file.is_file());
            let draft = old.draft == Some(true);
            if attempt <= MAX_REOPEN_ATTEMPTS {
                match self
                    .request_open(path, snapshot, draft, Some(&password))
                    .await
                {
                    Ok(info) => {
                        self.passwords.succeeded(old.doc_id);
                        moved.push((old.doc_id, info.doc_id));
                        restored.push(info);
                        continue;
                    }
                    Err(error) if error.code == ErrorCode::EngineRestarted.code() => return None,
                    Err(error) => tracing::warn!("有密码的文档在引擎重启后没能接上：{error}"),
                }
            }
            // 接不上，界面会关掉它。有自动备份、或者是草稿的记进恢复清单，下次启动还能恢复
            if snapshot.is_some() || draft {
                self.hold(path, snapshot, now_ms());
            }
        }
        for &(old_id, new_id) in &moved {
            let Some(password) = self.passwords.owner(old_id) else {
                continue;
            };
            let Some(doc) = restored
                .iter_mut()
                .find(|doc| doc.doc_id == new_id && doc.permissions.is_some())
            else {
                continue;
            };
            match self.request_unlock(new_id, &password).await {
                Ok(info) => doc.permissions = info.permissions,
                Err(error) if error.code == ErrorCode::EngineRestarted.code() => return None,
                // 比如文件在别处改过、换了密码：照限制开着，界面要用到时再问
                Err(error) => tracing::warn!("引擎重启后没能再解开文档的限制：{error}"),
            }
        }
        self.passwords.renumber(&moved);
        for doc in &mut restored {
            self.label(doc);
        }
        // 没有没保存的修改的共享模板，引擎重新读的是磁盘上现在的内容：记录跟着改
        let reread: Vec<PathBuf> = restored
            .iter()
            .filter(|doc| !doc.unsaved && doc.template.as_ref().is_some_and(|t| t.shared))
            .map(|doc| PathBuf::from(&doc.path))
            .collect();
        for path in reread {
            self.record_stamp(&path).await;
        }
        Some(restored)
    }

    /// 只发 `doc.unlock`。
    async fn request_unlock(&self, doc_id: u32, password: &Secret) -> Result<DocInfo, RpcError> {
        let params = json!({ "docId": doc_id, "ownerPassword": password.expose() });
        let value = self.supervisor.request(method::DOC_UNLOCK, params).await?;
        let mut info: DocInfo = serde_json::from_value(value).map_err(|e| {
            ErrorCode::Internal.error_with(format!("doc.unlock 的返回值看不懂：{e}"))
        })?;
        self.label(&mut info);
        Ok(info)
    }

    /// 用权限密码解开作者的限制（[`unlock_document`]）：请引擎核对（`doc.unlock`），改记着的那份文档，记住密码
    ///（引擎重启后再解一次）。超过 127 字节的和打开密码一样截短再试。
    async fn lift_restrictions(&self, doc_id: u32, password: Secret) -> Result<DocInfo, RpcError> {
        let (pin, _) = self.pin(doc_id)?;
        // C 字符串里不能有 NUL，这样的密码一定不对
        if password.expose().contains('\0') {
            return Err(ErrorCode::PasswordWrong.error());
        }
        let (info, password) = match self.request_unlock(doc_id, &password).await {
            Ok(info) => (info, password),
            Err(error) if error.code == ErrorCode::PasswordWrong.code() => {
                // 超长的密码按规范只用前面一截（[`Secret::truncated`]）
                let Some(short) = password.truncated() else {
                    return Err(error);
                };
                self.still(&pin)?;
                (self.request_unlock(doc_id, &short).await?, short)
            }
            Err(error) => return Err(error),
        };
        // 等引擎的工夫里文档关了、引擎重启了就不记
        let now = self.still(&pin)?;
        // 本来就没有限制的（或者别的请求刚解开），引擎没核对这个密码，不记
        if now.permissions.is_some() {
            self.passwords.remember_owner(doc_id, password);
        }
        if let Ok(mut docs) = self.docs.lock()
            && let Some(doc) = docs.iter_mut().find(|doc| doc.doc_id == doc_id)
        {
            doc.permissions = info.permissions;
        }
        Ok(info)
    }

    pub(crate) fn docs(&self) -> Vec<DocInfo> {
        self.docs
            .lock()
            .map(|docs| docs.clone())
            .unwrap_or_default()
    }

    /// 认住开着的这份文档（[`crate::doc_pin`]）：要等别的事才请引擎动手的命令开头调一次，返回认住的东西和这份文档
    /// 现在的样子。没开着报 3005，引擎正在重启报 1002。
    pub(crate) fn pin(&self, doc_id: u32) -> Result<(DocPin, DocInfo), RpcError> {
        let docs = self.docs();
        let (pin, doc) = self
            .generation
            .pin(doc_id, self.supervisor.engine_pid(), &docs)?;
        Ok((pin, doc.clone()))
    }

    /// 这份开着的文档缺 `needs` 里哪一样许可就报 2006（《接口协议》12.1）：主进程弹对话框、起任务之前先查，引擎动手
    /// 时再查一遍。没开着的不在这里管，照原来的路报错。
    pub(crate) fn require(&self, doc_id: u32, needs: &[PermissionNeed]) -> Result<(), RpcError> {
        self.docs()
            .iter()
            .find(|doc| doc.doc_id == doc_id)
            .map_or(Ok(()), |doc| doc.require(needs))
    }

    /// 认住的还是那份文档时返回它现在的样子，动手前调。引擎换过报 1002，文档关掉了报 3005。
    pub(crate) fn still(&self, pin: &DocPin) -> Result<DocInfo, RpcError> {
        let docs = self.docs();
        self.generation
            .still(pin, self.supervisor.engine_pid(), &docs)
            .cloned()
    }

    /// 用户选过的套打底图文件。
    fn overlay_source(&self) -> Result<PathBuf, RpcError> {
        self.overlay_base
            .lock()
            .map_err(|_| ErrorCode::Internal.error())?
            .clone()
            .ok_or_else(|| RpcError::new(ErrorCode::InvalidArgument, "还没有选底图"))
    }

    /// 让引擎读底图文件的第 `page` 页（从 0 数）。
    async fn read_base_page(&self, path: &Path, page: u32) -> Result<OverlayBasePage, RpcError> {
        let request = OverlayBasePageParams {
            path: path.to_string_lossy().into_owned(),
            page,
            max_side: OVERLAY_PREVIEW_SIDE,
        };
        let value = self
            .supervisor
            .request(
                method::OVERLAY_BASE_PAGE,
                serde_json::to_value(request)
                    .map_err(|_| ErrorCode::Internal.error_with("无法读取底图"))?,
            )
            .await?;
        serde_json::from_value(value).map_err(|e| {
            ErrorCode::Internal.error_with(format!("overlay.basePage 的返回值看不懂：{e}"))
        })
    }

    fn forget(&self, doc_id: u64) {
        let closed = self.docs.lock().ok().and_then(|mut docs| {
            let at = docs
                .iter()
                .position(|doc| u64::from(doc.doc_id) == doc_id)?;
            Some(docs.remove(at))
        });
        if let Some(doc) = &closed {
            self.passwords.forget(doc.doc_id);
            self.stamps.remove(Path::new(&doc.path));
        }
        if let Some(doc) = closed.filter(|doc| doc.draft == Some(true)) {
            self.templates.discard_draft(Path::new(&doc.path));
        }
    }

    fn replace_docs(&self, restored: Vec<DocInfo>) {
        if let Ok(mut docs) = self.docs.lock() {
            *docs = restored;
        }
    }

    /// 文档存好了：另存为之后路径和文件名是新的，界面重新加载时要按新的接回来。返回交给界面的标题。
    fn saved(&self, saved: &DocSaved) -> String {
        self.note_path(Path::new(&saved.path));
        let title = self.moved(saved.doc_id, &saved.path, &saved.title);
        if let Ok(mut docs) = self.docs.lock()
            && let Some(doc) = docs.iter_mut().find(|doc| doc.doc_id == saved.doc_id)
        {
            doc.unsaved = false;
            doc.version = saved.version;
        }
        title
    }

    /// 文档现在存在 `path`：改记着的路径和标题（是不是模板重新认），草稿的原文件删掉。返回交给界面的标题。
    fn moved(&self, doc_id: u32, path: &str, title: &str) -> String {
        let template = self.template_doc(Path::new(path));
        let shown = match &template {
            Some(TemplateDoc::Mine { name, .. }) => template_docs::file_title(name),
            _ => title.to_owned(),
        };
        let draft = self.docs.lock().ok().and_then(|mut docs| {
            let doc = docs.iter_mut().find(|doc| doc.doc_id == doc_id)?;
            let previous = std::mem::replace(&mut doc.path, path.to_owned());
            title.clone_into(&mut doc.title);
            template_docs::label(doc, template);
            doc.draft.take().filter(|draft| *draft).map(|_| previous)
        });
        if let Some(draft) = draft {
            self.templates.discard_draft(Path::new(&draft));
        }
        shown
    }
}

/// 读文件现在的大小和修改时间（可能在网络盘上，不占异步运行时的线程）；读不到是 `None`。
async fn read_stamp(path: &Path) -> Option<Stamp> {
    let path = path.to_owned();
    tauri::async_runtime::spawn_blocking(move || Stamp::read(&path).ok())
        .await
        .ok()
        .flatten()
}

/// 现在的 Unix 毫秒数。
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 界面能不能直接调这个方法（参数另查，见 [`check_params`]）。
fn forwardable(name: &str) -> bool {
    !(name.starts_with("session.")
        || name.starts_with("bench.")
        || name == method::DOC_OPEN
        || name == method::DOC_CREATE_BLANK
        || name == method::DOC_EXPORT_TEMPLATE
        || name == method::DOC_WRITE_COPY
        || name == method::DOC_UNLOCK
        || name == method::OBJ_IMAGE_SOURCE
        || name == method::OBJ_EXPORT_IMAGE
        || name == method::DOC_CREATE_BUILTIN
        || name == method::DOC_CREATE_OVERLAY
        || name == method::OVERLAY_BASE_PAGE
        || name == method::TEMPLATE_BUILTINS
        || name == method::TEMPLATE_INSPECT
        || name == method::PAGE_EXTRACT
        || name == method::BATCH_PREPARE
        || name == method::PRINT_PREVIEW
        || name == method::PRINT_CHECK
        || name == method::PRINT_CALIBRATION
        || name == method::TILE_FETCH)
}

/// 界面发来的参数里不能带路径：`doc.save` 只能存回打开的文件，另存为走 [`choose_save_path`]；`page.insert` 只能
/// 插空白页，从文件插入走 [`insert_pages_dialog`]（对话框都由主进程弹）。
fn check_params(name: &str, params: &Value) -> Result<(), RpcError> {
    if name == method::DOC_SAVE && params.get("path").is_some() {
        return Err(ErrorCode::InvalidArgument
            .error_with("界面不能指定保存的路径，另存为要走主进程的对话框"));
    }
    if name == method::PAGE_INSERT
        && params
            .get("source")
            .is_some_and(|source| source.get("blank").is_none())
    {
        return Err(ErrorCode::InvalidArgument
            .error_with("界面只能插入空白页，从文件插入要走主进程的对话框"));
    }
    Ok(())
}

/// 文档类请求：原样转给引擎，原样把结果或错误带回来。
#[tauri::command]
async fn engine_request(
    shell: State<'_, Shell>,
    method: String,
    params: Option<Value>,
) -> Result<Value, RpcError> {
    if !forwardable(&method) {
        return Err(ErrorCode::Protocol.error_with(format!("界面不能直接调用 {method}")));
    }
    let params = params.unwrap_or_else(|| json!({}));
    check_params(&method, &params)?;
    if method == method::DOC_SAVE
        && let Some(doc_id) = params.get("docId").and_then(Value::as_u64)
        && let Some(doc) = shell
            .docs()
            .into_iter()
            .find(|doc| u64::from(doc.doc_id) == doc_id)
    {
        // 模板（含模板库里的）由主进程经手；模板库、草稿目录里别的文件不能直接存
        let path = Path::new(&doc.path);
        if shell.template_doc(path).is_some() {
            return template_commands::save_document(&shell, &doc, params).await;
        }
        if shell.templates.protects(path) {
            return Err(ErrorCode::InvalidArgument.error_with("请使用另存为选择 PDF 的保存位置"));
        }
    }
    // 只为了记账看一眼 doc.close 的 docId，别的字段不碰。
    let closing = (method == method::DOC_CLOSE)
        .then(|| params.get("docId").and_then(Value::as_u64))
        .flatten();
    let result = shell.supervisor.request(&method, params).await?;
    if let Some(doc_id) = closing {
        shell.forget(doc_id);
    }
    Ok(result)
}

/// 弹“打开”对话框；用户选了文件就让引擎打开。取消返回 `null`，有打开密码的也返回 `null`（界面另外收到
/// [`PASSWORD_EVENT`]）。
#[tauri::command]
async fn open_document_dialog(
    window: WebviewWindow,
    shell: State<'_, Shell>,
) -> Result<Option<DocInfo>, RpcError> {
    let picked = rfd::AsyncFileDialog::new()
        .set_title("打开")
        .add_filter("PDF 文档", &["pdf"])
        .set_parent(&window)
        .pick_file()
        .await;
    match picked {
        Some(file) => Ok(shell.open(file.path()).await?.document()),
        None => Ok(None),
    }
}

/// 模板列表：内置的在前（`builtin:` 加内置模板的编号，固定的先后），后面是用户存的模板。内置模板的列表向引擎
/// 问一次就记下来；引擎这时答不上来，就只有用户的模板，不报错，下次再问。
#[tauri::command]
async fn template_list(shell: State<'_, Shell>) -> Result<Vec<TemplateEntry>, RpcError> {
    let templates = shell.templates.clone();
    let user = tauri::async_runtime::spawn_blocking(move || templates.list())
        .await
        .map_err(|_| ErrorCode::Internal.error_with("读取模板库失败"))??;
    let mut all = shell
        .builtin_templates
        .entries(|| {
            shell
                .supervisor
                .request(method::TEMPLATE_BUILTINS, json!({}))
        })
        .await;
    all.extend(user);
    Ok(all)
}

/// 按序号批量生成：检查不通过时报错；通过了起任务进程，返回任务编号，进度和结果走 `job.*` 事件。
#[tauri::command]
async fn batch_serial(
    app: AppHandle,
    doc_id: u32,
    total: u32,
    start: u64,
    step: u64,
) -> Result<u32, RpcError> {
    let engine =
        engine_bin().map_err(|error| ErrorCode::Internal.error_with(format!("{error:#}")))?;
    batch_job::start_serial_batch(app, engine, doc_id, total, start, step).await
}

/// 按网格拆分：把要拆的页写成快照，起任务进程，返回任务编号，进度和结果走 `job.*` 事件。
#[tauri::command]
async fn split_grid(app: AppHandle, params: SplitGridParams) -> Result<u32, RpcError> {
    let engine =
        engine_bin().map_err(|error| ErrorCode::Internal.error_with(format!("{error:#}")))?;
    batch_job::start_split_grid(app, engine, params).await
}

/// 取消任务：结束任务进程，随后发 `job.failed`（`cancelled` 为真）。
#[tauri::command]
fn cancel_job(shell: State<'_, Shell>, job_id: u32) {
    shell.jobs.cancel(job_id);
}

/// 系统里的打印机，默认的排最前。
#[tauri::command]
async fn printers_list() -> Result<Vec<PrinterInfo>, RpcError> {
    printing::printers_list().await
}

/// 一台打印机的纸张、分辨率、双面、彩色、逐份、最多几份，加上驱动校验过的驱动设置和上次用的偏移、纸张。
#[tauri::command]
async fn printer_capabilities(
    shell: State<'_, Shell>,
    params: PrinterCapabilitiesParams,
) -> Result<PrinterCapabilities, RpcError> {
    printing::printer_capabilities(&shell, params).await
}

/// 弹驱动自己的“属性”对话框（父窗口是主窗口），返回改过的驱动设置；取消返回 `null`。
#[tauri::command]
async fn printer_properties(
    window: WebviewWindow,
    params: PrinterPropertiesParams,
) -> Result<Option<String>, RpcError> {
    printing::printer_properties(&window, params).await
}

/// 打印预览：按这份设置把这一页画在纸上，`print.preview` 在引擎里做。
#[tauri::command]
async fn print_preview(
    shell: State<'_, Shell>,
    params: PrintPreviewParams,
) -> Result<PrintPreview, RpcError> {
    printing::print_preview(&shell, params).await
}

/// 打印前的条码检查：查这一页上的条码，按这份设置排在纸上之后读不读得出来、有没有被切掉、模块够不够宽，`print.check`
/// 在引擎里做。`settings` 是 `null`（还没选打印机）时按页面本身、203 dpi 的标签打印机查。
#[tauri::command]
async fn print_check(
    shell: State<'_, Shell>,
    params: PrintCheckParams,
) -> Result<PrintCheck, RpcError> {
    printing::print_check(&shell, params).await
}

/// 开始打印：检查参数、（打印到文件的打印机）问存到哪里、写快照、起任务进程，返回任务编号，进度和结果走 `job.*`
/// 事件。打印到文件时用户取消了选文件，返回 `null`。
#[tauri::command]
async fn print_start(
    app: AppHandle,
    window: WebviewWindow,
    params: PrintStartParams,
) -> Result<Option<u32>, RpcError> {
    let engine =
        engine_bin().map_err(|error| ErrorCode::Internal.error_with(format!("{error:#}")))?;
    printing::print_start(app, window, engine, params).await
}

/// 打一张打印校准页（[`PrintCalibrateParams`]），返回任务编号；打印到文件时用户取消了选文件，返回 `null`。
#[tauri::command]
async fn print_calibrate(
    app: AppHandle,
    window: WebviewWindow,
    params: PrintCalibrateParams,
) -> Result<Option<u32>, RpcError> {
    let engine =
        engine_bin().map_err(|error| ErrorCode::Internal.error_with(format!("{error:#}")))?;
    printing::print_calibrate(app, window, engine, params).await
}

/// 导出为图片：检查参数、问存到哪里、写快照、起任务进程，返回任务编号、张数和名字，进度和结果走 `job.*` 事件。
/// 用户取消了选位置返回 `null`。
#[tauri::command]
async fn export_images(
    app: AppHandle,
    window: WebviewWindow,
    params: ExportImagesParams,
) -> Result<Option<ExportImagesStarted>, RpcError> {
    let engine =
        engine_bin().map_err(|error| ErrorCode::Internal.error_with(format!("{error:#}")))?;
    export::export_images(app, window, engine, params).await
}

/// 在资源管理器里选中这次导出的第一张图，或者打印到文件写出的那个文件。任务没做完、没做成、没有这个任务时报错。
#[tauri::command]
fn export_reveal(shell: State<'_, Shell>, job_id: u32) -> Result<(), RpcError> {
    export::export_reveal(&shell, job_id)
}

/// 导出原图：问引擎这张图导出来是什么格式、弹“另存为”、请引擎写出去（[`original_image`]）。用户取消了选位置返回
/// `null`。
#[tauri::command]
async fn export_original(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    params: ExportOriginalParams,
) -> Result<Option<OriginalExported>, RpcError> {
    original_image::export_original(window, &shell, params).await
}

/// 在资源管理器里选中某次导出原图写出的文件。没有这个号、文件已经不在了时报错。
#[tauri::command]
fn export_original_reveal(shell: State<'_, Shell>, export_id: u32) -> Result<(), RpcError> {
    original_image::reveal(&shell.originals, export_id)
}

/// 优化保存第一步：弹“另存为”问存到哪里，用户取消返回 `false`。已签名、加密的文档在弹框之前就报错。
#[tauri::command]
async fn choose_optimize_path(
    app: AppHandle,
    window: WebviewWindow,
    doc_id: u32,
) -> Result<bool, RpcError> {
    optimize::choose_optimize_path(app, window, doc_id).await
}

/// 优化保存第二步：把文档无损优化后存到选好的地方。
#[tauri::command]
async fn optimize_save(app: AppHandle, doc_id: u32) -> Result<OptimizeStarted, RpcError> {
    let engine =
        engine_bin().map_err(|error| ErrorCode::Internal.error_with(format!("{error:#}")))?;
    optimize::optimize_save(app, engine, doc_id).await
}

/// 记下这台打印机的打印偏移（不动记着的纸张）。
#[tauri::command]
async fn printer_remember_offset(
    shell: State<'_, Shell>,
    params: PrinterOffsetParams,
) -> Result<(), RpcError> {
    printing::printer_remember_offset(&shell, &params)
}

/// 记着打印偏移或纸张的打印机，按名字排。
#[tauri::command]
fn printer_memories(shell: State<'_, Shell>) -> Vec<PrinterRecord> {
    printing::printer_memories(&shell)
}

/// 删掉一台打印机的记录，返回剩下的。
#[tauri::command]
async fn printer_forget(
    shell: State<'_, Shell>,
    printer: String,
) -> Result<Vec<PrinterRecord>, RpcError> {
    printing::printer_forget(&shell, &printer)
}

/// 新建文档：`template_id` 有值时从模板新建（这时 `blank` 必须是空）；否则按 `blank` 建空白文档，`blank` 也没有
/// 时是一页 A4。都是在草稿目录里生成一份“未命名-n.pdf”，打开之后返回文档信息。`template_id` 以 `builtin:` 开头
/// 的是内置模板，请引擎现做到草稿路径；别的是用户存的模板（`shared:` 开头的在共享文件夹里），复制模板文件。从有
/// 打开密码的模板新建时返回 `null`，草稿等界面问到密码再打开。
#[tauri::command]
async fn create_document(
    shell: State<'_, Shell>,
    template_id: Option<String>,
    blank: Option<BlankPage>,
) -> Result<Option<DocInfo>, RpcError> {
    let source = check_new_document(template_id.as_deref(), blank)?;
    let draft = shell.templates.prepare_draft()?;
    match source {
        NewDocument::Builtin(id) => {
            let request = DocCreateBuiltinParams {
                path: draft.path.to_string_lossy().into_owned(),
                id: id.to_owned(),
            };
            shell
                .supervisor
                .request(
                    method::DOC_CREATE_BUILTIN,
                    serde_json::to_value(request)
                        .map_err(|_| ErrorCode::Internal.error_with("无法新建文档"))?,
                )
                .await?;
        }
        NewDocument::Template(id) => {
            let shared = id.starts_with(shared_templates::TEMPLATE_PREFIX);
            let source = if shared {
                template_commands::find_shared(&shell, id.to_owned())
                    .await?
                    .1
                    .path
            } else {
                shell.templates.template_path(id)?
            };
            let target = draft.path.clone();
            // 只拷内容：共享文件夹里只读的文件拷成草稿不能还是只读的
            tauri::async_runtime::spawn_blocking(move || {
                template_library::copy_contents(&source, &target).map_err(|error| {
                    if shared {
                        shared_templates::file_error(&source, &error)
                    } else {
                        template_library::library_io(error)
                    }
                })
            })
            .await
            .map_err(|_| ErrorCode::Internal.error_with("复制模板失败"))??;
        }
        NewDocument::Blank {
            width,
            height,
            pages,
        } => {
            let request = DocCreateBlankParams {
                path: draft.path.to_string_lossy().into_owned(),
                width,
                height,
                pages,
            };
            shell
                .supervisor
                .request(
                    method::DOC_CREATE_BLANK,
                    serde_json::to_value(request)
                        .map_err(|_| ErrorCode::Internal.error_with("无法新建文档"))?,
                )
                .await?;
        }
    }
    let opened = shell.open(&draft.path).await?;
    // 要密码的草稿也留着：问到密码再打开它，用户不开了才删
    draft.keep();
    // 记下最近用过的模板（要密码、先开密码框的也算）
    if let Some(id) = &template_id {
        shell.recent.add_template(id);
    }
    Ok(opened.document())
}

/// 空白页一边最短 10 mm。
const MIN_BLANK_SIDE_MM: f64 = 10.0;
/// 空白页一边最长 5080 mm，就是 PDF 页面的上限 14400 pt（`magpdf_ipc::messages::MAX_BLANK_SIDE_PT`）。
const MAX_BLANK_SIDE_MM: f64 = 5080.0;
/// 界面按 mm 填、换成 pt 再传过来，换算有舍入误差：差不到这么多的边界值照样算在范围里。
const BLANK_SIDE_TOLERANCE_MM: f64 = 1e-6;
/// 没有指定纸张时新建的空白文档：一页 A4。
const A4_WIDTH_PT: f32 = 210.0 * 72.0 / 25.4;
const A4_HEIGHT_PT: f32 = 297.0 * 72.0 / 25.4;

/// 新建空白文档的纸张：宽、高（pt，已经按方向换好）和页数。界面发来的，主进程先查范围再交给引擎，引擎自己还会再查
/// 一遍（[`DocCreateBlankParams`]）。
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlankPage {
    width: f64,
    height: f64,
    pages: u32,
}

/// 检查过的新建请求。
#[derive(Debug, Clone, Copy, PartialEq)]
enum NewDocument<'a> {
    /// 从模板库里这个编号的模板新建。
    Template(&'a str),
    /// 内置模板（不带 `builtin:` 前缀的编号），请引擎现做。
    Builtin(&'a str),
    /// 空白文档：宽、高（pt）、页数。
    Blank { width: f32, height: f32, pages: u32 },
}

/// 新建参数不对。界面直接把 `message` 显示给用户，所以写成说得清楚的中文，不用错误码自带的“参数不合法”。
fn invalid_new_document(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::InvalidArgument, message)
}

/// 一边（pt）在不在 10 mm 到 5080 mm 之间。不是数、无穷大自然不在范围里。
fn blank_side_in_range(pt: f64) -> bool {
    let mm = pt * 25.4 / 72.0;
    (MIN_BLANK_SIDE_MM - BLANK_SIDE_TOLERANCE_MM..=MAX_BLANK_SIDE_MM + BLANK_SIDE_TOLERANCE_MM)
        .contains(&mm)
}

/// 检查 `create_document` 的参数。`template_id` 和 `blank` 只能给一个；都没给时是一页 A4（老的调用）。
fn check_new_document(
    template_id: Option<&str>,
    blank: Option<BlankPage>,
) -> Result<NewDocument<'_>, RpcError> {
    let blank = match (template_id, blank) {
        (Some(_), Some(_)) => {
            return Err(invalid_new_document(
                "新建文档只能从模板或者空白文档中选一样",
            ));
        }
        (Some(id), None) => {
            return match id.strip_prefix(BUILTIN_PREFIX) {
                Some(builtin) if valid_builtin_id(builtin) => Ok(NewDocument::Builtin(builtin)),
                Some(_) => Err(invalid_new_document("内置模板的编号不合法")),
                None => Ok(NewDocument::Template(id)),
            };
        }
        (None, None) => {
            return Ok(NewDocument::Blank {
                width: A4_WIDTH_PT,
                height: A4_HEIGHT_PT,
                pages: 1,
            });
        }
        (None, Some(blank)) => blank,
    };
    for (side, name) in [(blank.width, "宽度"), (blank.height, "高度")] {
        if !blank_side_in_range(side) {
            return Err(invalid_new_document(format!(
                "页面{name}要在 {MIN_BLANK_SIDE_MM} 到 {MAX_BLANK_SIDE_MM} mm 之间"
            )));
        }
    }
    if !(1..=MAX_BLANK_PAGES).contains(&blank.pages) {
        return Err(invalid_new_document(format!(
            "页数要在 1 到 {MAX_BLANK_PAGES} 之间"
        )));
    }
    Ok(NewDocument::Blank {
        // 范围查过了，转成引擎用的 f32 不会溢出
        width: blank.width as f32,
        height: blank.height as f32,
        pages: blank.pages,
    })
}

/// 测试时由这个环境变量指定另存到哪里，不弹系统对话框。
const SAVE_AS_ENV: &str = "MAGPDF_SAVE_AS";

/// 弹“另存为”对话框（系统对话框自己会问要不要覆盖已有的文件）；用户选好了记下那个地方，返回 `true`，
/// 界面准备好了（保存时要写的识别文字层写好了）再调 [`save_to_chosen_path`] 存；取消返回 `false`。
/// 没写扩展名时补上 `.pdf`。路径不交给界面。
#[tauri::command]
async fn choose_save_path(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    doc_id: u32,
) -> Result<bool, RpcError> {
    let (pin, current) = shell.pin(doc_id)?;
    let chosen = match std::env::var_os(SAVE_AS_ENV).filter(|path| !path.is_empty()) {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            let dialog = rfd::AsyncFileDialog::new()
                .set_title("另存为")
                .add_filter("PDF 文档", &["pdf"])
                .set_file_name(document_file_name(&current))
                .set_parent(&window);
            let file = start_beside(dialog, &current).save_file().await;
            file.map(|file| file.path().to_path_buf())
        }
    };
    let Some(mut path) = chosen else {
        return Ok(false);
    };
    if path.extension().is_none() {
        path.set_extension("pdf");
    }
    if shell.templates.protects(&path) {
        return Err(ErrorCode::InvalidArgument.error_with("请在模板库和草稿目录之外保存"));
    }
    magpdf_diag::scrub::note_private_path(&path);
    // 对话框开着的工夫里引擎重启过就现在报错，界面不用接着写文字层
    shell.still(&pin)?;
    shell.chosen_paths.choose(pin, path)?;
    Ok(true)
}

/// 让引擎把文档存到 [`choose_save_path`] 选好的地方（选过一次只能存一次）。不指定保存方式：引擎对已签名的文档
/// 增量保存（签名还有效），别的完整重写（文件最小）。
#[tauri::command]
async fn save_to_chosen_path(
    shell: State<'_, Shell>,
    doc_id: u32,
) -> Result<DocSaveResult, RpcError> {
    let (path, _) = shell
        .chosen_paths
        .take(doc_id, "还没有选好另存为的地方", |pin| {
            shell.still(pin)
        })?;
    let previous = shell
        .docs()
        .into_iter()
        .find(|doc| doc.doc_id == doc_id)
        .map(|doc| PathBuf::from(doc.path));
    let value = shell
        .supervisor
        .request(
            method::DOC_SAVE,
            json!({ "docId": doc_id, "path": path.to_string_lossy() }),
        )
        .await?;
    let saved: DocSaveResult = serde_json::from_value(value)
        .map_err(|e| ErrorCode::Internal.error_with(format!("doc.save 的返回值看不懂：{e}")))?;
    // 记着的文档马上指向新地方（`doc.saved` 事件可能还没处理到），界面这时去问 `open_documents` 也对得上
    shell.moved(doc_id, &saved.path, &saved.title);
    // 另存为成功：新地方记进最近打开的文档（存进共享模板文件夹的算模板，不记）
    if let Some(doc) = shell.docs().into_iter().find(|doc| doc.doc_id == doc_id) {
        shell.recent.add_document(&doc);
    }
    let target = PathBuf::from(&saved.path);
    if let Some(previous) = previous.filter(|previous| path_key(previous) != path_key(&target)) {
        shell.stamps.remove(&previous);
    }
    if matches!(
        shell.template_doc(&target),
        Some(TemplateDoc::Shared { .. })
    ) {
        shell.record_stamp(&target).await;
    }
    Ok(saved)
}

/// 现在的偏好设置。
#[tauri::command]
fn settings_get(shell: State<'_, Shell>) -> Settings {
    shell.settings.get()
}

/// 改几项偏好设置，写进 settings.json，返回改完的设置。撤销步数、恢复文件间隔变了时告诉引擎。
#[tauri::command]
async fn settings_set(shell: State<'_, Shell>, patch: SettingsPatch) -> Result<Settings, RpcError> {
    let settings = shell.settings.set(&patch)?;
    if patch.touches_engine() {
        shell
            .supervisor
            .configure(shell.settings.engine_config())
            .await?;
    }
    Ok(settings)
}

/// 弹“插入页面”对话框，用户选了 PDF 就让引擎把它的全部页插在文档的第 `at` 页，返回 `page.insert` 的应答
///（`{version}`）；取消返回 `null`。对话框从这份文档所在的目录开始。
#[tauri::command]
async fn insert_pages_dialog(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    doc_id: u32,
    base_version: u32,
    at: u32,
) -> Result<Option<Value>, RpcError> {
    let (pin, current) = shell.pin(doc_id)?;
    current.require(&[PermissionNeed::Assemble])?;
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("插入页面")
        .add_filter("PDF 文档", &["pdf"])
        .set_parent(&window);
    let Some(file) = start_beside(dialog, &current).pick_file().await else {
        return Ok(None);
    };
    magpdf_diag::scrub::note_private_path(file.path());
    // 选文件的工夫里引擎可能重启过
    shell.still(&pin)?;
    let params = json!({
        "docId": doc_id,
        "baseVersion": base_version,
        "at": at,
        "source": { "file": { "path": file.path().to_string_lossy() } },
    });
    Ok(Some(
        shell
            .supervisor
            .request(method::PAGE_INSERT, params)
            .await?,
    ))
}

/// 弹“提取页面”对话框（系统对话框自己会问要不要覆盖），用户选好了就让引擎把这几页（`pageId`，按给的先后）存到
/// 那里；取消返回 `null`。默认文件名是“原名-提取.pdf”，没写扩展名时补上 `.pdf`。不能存进模板库，也不能存到正开着
/// 的文档上。
#[tauri::command]
async fn extract_pages_dialog(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    doc_id: u32,
    page_ids: Vec<u32>,
) -> Result<Option<PageExtractResult>, RpcError> {
    let (pin, current) = shell.pin(doc_id)?;
    current.require(&[PermissionNeed::Copy])?;
    let dialog = rfd::AsyncFileDialog::new()
        .set_title("提取页面")
        .add_filter("PDF 文档", &["pdf"])
        .set_file_name(format!("{}-提取.pdf", document_stem(&current.title)))
        .set_parent(&window);
    let Some(file) = start_beside(dialog, &current).save_file().await else {
        return Ok(None);
    };
    let mut path = file.path().to_path_buf();
    if path.extension().is_none() {
        path.set_extension("pdf");
    }
    if shell.templates.protects(&path) {
        return Err(ErrorCode::InvalidArgument.error_with("请在模板库和草稿目录之外保存"));
    }
    // 查现在的清单：对话框开着的工夫里可能又打开了别的文件
    if shell.docs().iter().any(|doc| Path::new(&doc.path) == path) {
        return Err(ErrorCode::InvalidArgument.error_with("这份文件正开着，请换一个文件名"));
    }
    magpdf_diag::scrub::note_private_path(&path);
    // 选位置的工夫里引擎可能重启过
    shell.still(&pin)?;
    let value = shell
        .supervisor
        .request(
            method::PAGE_EXTRACT,
            json!({ "docId": doc_id, "pageIds": page_ids, "path": path.to_string_lossy() }),
        )
        .await?;
    let extracted: PageExtractResult = serde_json::from_value(value)
        .map_err(|e| ErrorCode::Internal.error_with(format!("page.extract 的返回值看不懂：{e}")))?;
    Ok(Some(extracted))
}

/// 测试时由这个环境变量指定底图文件，不弹系统对话框。
const OVERLAY_BASE_ENV: &str = "MAGPDF_OVERLAY_BASE";
/// 套打底图预览图长边的像素数。
const OVERLAY_PREVIEW_SIDE: u32 = 2400;
const _: () = assert!(OVERLAY_PREVIEW_SIDE <= magpdf_ipc::messages::OVERLAY_PREVIEW_MAX_SIDE);

/// 弹对话框选套打模板的底图（PDF 或图片），返回它的文件名和第一页；取消返回 `null`。引擎读得出来才换掉上次选的
/// 文件，所以取消、读不了时以前选的还算数。
#[tauri::command]
async fn overlay_pick_base(
    window: WebviewWindow,
    shell: State<'_, Shell>,
) -> Result<Option<OverlayBase>, RpcError> {
    let picked = match std::env::var_os(OVERLAY_BASE_ENV).filter(|path| !path.is_empty()) {
        Some(path) => Some(PathBuf::from(path)),
        None => rfd::AsyncFileDialog::new()
            .set_title("选择底图")
            .add_filter("PDF 或图片", &["pdf", "jpg", "jpeg", "png"])
            .set_parent(&window)
            .pick_file()
            .await
            .map(|file| file.path().to_path_buf()),
    };
    let Some(path) = picked else {
        return Ok(None);
    };
    magpdf_diag::scrub::note_private_path(&path);
    let first = shell.read_base_page(&path, 0).await?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    *shell
        .overlay_base
        .lock()
        .map_err(|_| ErrorCode::Internal.error())? = Some(path);
    Ok(Some(OverlayBase { name, first }))
}

/// 选好的底图文件的第 `page` 页（从 0 数）。
#[tauri::command]
async fn overlay_base_page(
    shell: State<'_, Shell>,
    page: u32,
) -> Result<OverlayBasePage, RpcError> {
    let path = shell.overlay_source()?;
    shell.read_base_page(&path, page).await
}

/// 用选好的底图做一份套打草稿“未命名-n”并打开，返回文档信息（同 [`create_document`]）。
#[tauri::command]
async fn overlay_create(shell: State<'_, Shell>, cut: OverlayBaseCut) -> Result<DocInfo, RpcError> {
    let source = shell.overlay_source()?;
    let draft = shell.templates.prepare_draft()?;
    let request = DocCreateOverlayParams {
        path: draft.path.to_string_lossy().into_owned(),
        source: source.to_string_lossy().into_owned(),
        cut,
    };
    shell
        .supervisor
        .request(
            method::DOC_CREATE_OVERLAY,
            serde_json::to_value(request)
                .map_err(|_| ErrorCode::Internal.error_with("无法新建套打模板"))?,
        )
        .await?;
    // 引擎新做出来的，没有打开密码
    let document = shell.load(&draft.path, None, None).await?;
    draft.keep();
    Ok(document)
}

/// 用户要关窗（点了关闭按钮、Alt+F4、文件 > 退出）：先不关，交给界面问要不要保存没保存的修改
///（《交互设计》9.1“关闭前保存”）；界面答复 [`confirm_exit`] 才真的关。界面卡住、过了
/// [`CLOSE_ACK_TIMEOUT`] 还没有回 [`acknowledge_close_request`] 的话直接关，免得窗口永远关不掉。
fn on_window_event(window: &tauri::Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    let shell = window.state::<Shell>();
    if shell.exit_confirmed.load(Ordering::SeqCst) {
        return;
    }
    api.prevent_close();
    shell.close_acknowledged.store(false, Ordering::SeqCst);
    if let Err(error) = window.emit(CLOSE_REQUESTED_EVENT, ()) {
        tracing::warn!("关窗请求没有发到界面，直接关：{error}");
        shell.exit_confirmed.store(true, Ordering::SeqCst);
        let _ = window.close();
        return;
    }
    let window = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(CLOSE_ACK_TIMEOUT);
        let shell = window.state::<Shell>();
        if !shell.close_acknowledged.load(Ordering::SeqCst) {
            tracing::warn!("界面没有回应关窗请求，直接关");
            shell.exit_confirmed.store(true, Ordering::SeqCst);
            let _ = window.close();
        }
    });
}

/// 界面收到关窗请求了（它会自己问用户，问多久都行）。
#[tauri::command]
fn acknowledge_close_request(shell: State<'_, Shell>) {
    shell.close_acknowledged.store(true, Ordering::SeqCst);
}

/// 界面问过了，可以关：关掉主窗口，程序随之退出。
#[tauri::command]
fn confirm_exit(window: WebviewWindow, shell: State<'_, Shell>) {
    shell.exit_confirmed.store(true, Ordering::SeqCst);
    if let Err(error) = window.close() {
        tracing::warn!("主窗口没有关掉：{error}");
    }
}

/// 已经开着的文档。界面启动（或重新加载）时调一次。
#[tauri::command]
fn open_documents(shell: State<'_, Shell>) -> Vec<DocInfo> {
    shell.docs()
}

/// 上次没有正常退出时开着、现在还能重新打开的文档。没有就是空的；用户答复过之后也是空的。
#[tauri::command]
fn recoverable_documents(shell: State<'_, Shell>) -> Vec<RecoverableDocument> {
    let mut documents = shell
        .leftover
        .lock()
        .map(|leftover| leftover.documents.clone())
        .unwrap_or_default();
    for doc in &mut documents {
        doc.unsaved |= shell.templates.is_draft_path(&doc.path);
        if let Some(name) = shell.template_file_name(&doc.path) {
            doc.name = name;
        }
    }
    documents
}

/// 用户答复了崩溃恢复：重新打开选中的文档（`ids` 来自 [`recoverable_documents`]），然后把上次留下的恢复文件
/// 都删掉，不再问。返回打开了的文档；打不开的跳过（日志里不记文件名）。有打开密码的不在返回里，界面另外收到
/// [`PASSWORD_EVENT`]；它的备份记进主进程的恢复清单，用户取消了密码、关掉了程序也还在。
#[tauri::command]
async fn recover_documents(
    shell: State<'_, Shell>,
    ids: Vec<String>,
) -> Result<Vec<DocInfo>, RpcError> {
    // 做完之前不让“用密码打开”插进来：它要用的是这里记下的备份
    let _one = shell.passwords.opening.lock().await;
    let leftover = shell
        .leftover
        .lock()
        .map(|mut leftover| std::mem::take(&mut *leftover))
        .unwrap_or_default();
    let mut opened = Vec::new();
    // 从备份重新打开了的（备份记进了这一次的恢复文件）、等着输密码的（记进了恢复清单）：备份留着
    let mut kept: Vec<&Path> = Vec::new();
    // 要密码的都记进了恢复清单。没写成的话，上次的恢复文件也先不删
    let mut recorded = true;
    for doc in leftover.documents.iter().filter(|d| ids.contains(&d.id)) {
        let from = doc.snapshot.as_deref();
        match shell
            .open_from(&doc.path, from, Some(doc.modified_ms))
            .await
        {
            Ok(Opened::Document(info)) => {
                kept.extend(from);
                opened.push(info);
            }
            Ok(Opened::NeedsPassword { held }) => {
                kept.extend(from);
                recorded &= held;
            }
            Err(error) => tracing::warn!("上次开着的文档没能重新打开：{error}"),
        }
    }
    for doc in leftover.documents.iter().filter(|d| !ids.contains(&d.id)) {
        shell.templates.discard_draft(&doc.path);
    }
    for snapshot in leftover
        .snapshots
        .iter()
        .filter(|s| !kept.contains(&s.as_path()))
    {
        let _ = std::fs::remove_file(snapshot);
    }
    for file in leftover.files.iter().filter(|_| recorded) {
        let _ = std::fs::remove_file(file);
        let _ = std::fs::remove_file(file.with_extension("json.tmp"));
    }
    // 打开了的、等着密码的照原来记的大小、修改时间；别的不要了
    let waiting: Vec<PathBuf> = shell
        .passwords
        .requests()
        .iter()
        .filter_map(|request| shell.passwords.get(request.token))
        .map(|waiting| waiting.path)
        .collect();
    let docs = shell.docs();
    shell.stamps.retain(
        docs.iter()
            .map(|doc| Path::new(&doc.path))
            .chain(waiting.iter().map(PathBuf::as_path)),
    );
    if recorded {
        shell.stamps.discard_previous();
    }
    Ok(opened)
}

/// 还在等打开密码的文档。界面启动（或重新加载）时问一次：命令行给的文档在窗口建好之前就打开过了。
#[tauri::command]
fn pending_passwords(shell: State<'_, Shell>) -> Vec<PasswordRequest> {
    let mut requests = shell.passwords.requests();
    for request in &mut requests {
        if let Some(waiting) = shell.passwords.get(request.token)
            && let Some(name) = shell.template_file_name(&waiting.path)
        {
            request.name = name;
        }
    }
    requests
}

/// 用用户输的密码打开号是 `token` 的那一份。密码不对时报 `E_PASSWORD_WRONG`，它接着等。
#[tauri::command]
async fn open_with_password(
    shell: State<'_, Shell>,
    token: u32,
    password: Secret,
) -> Result<DocInfo, RpcError> {
    shell.unlock(token, password).await
}

/// 用权限密码解开号是 `doc_id` 的文档作者设的限制，返回解开之后的样子（没有 `permissions` 了）。密码不对、只是打开
/// 密码时报 `E_PASSWORD_WRONG`。
#[tauri::command]
async fn unlock_document(
    shell: State<'_, Shell>,
    doc_id: u32,
    password: Secret,
) -> Result<DocInfo, RpcError> {
    shell.lift_restrictions(doc_id, password).await
}

/// 用户不开号是 `token` 的那一份了。还没打开过的新草稿删掉；崩溃恢复来的，备份和恢复清单留着，下次启动还能恢复。
#[tauri::command]
fn cancel_password(shell: State<'_, Shell>, token: u32) {
    if let Some(waiting) = shell.passwords.remove(token)
        && waiting.draft
        && waiting.recovered.is_none()
    {
        shell.templates.discard_draft(&waiting.path);
    }
}

/// 界面取瓦片走哪条路：`sharedBuffer`（[`crate::shared_tiles`]）或 `protocol`（《接口协议》3.3）。
#[tauri::command]
fn tile_transport(shell: State<'_, Shell>) -> &'static str {
    if shell.shared_tiles.is_some() {
        "sharedBuffer"
    } else {
        "protocol"
    }
}

/// 把共享缓冲区交给页面，返回块数。页面每次加载调一次。
#[tauri::command]
async fn attach_tile_buffers(
    window: WebviewWindow,
    shell: State<'_, Shell>,
) -> Result<usize, String> {
    let tiles = shell
        .shared_tiles
        .clone()
        .ok_or_else(|| "没有打开共享缓冲区".to_owned())?;
    tiles.attach(&window).await
}

/// 把一块瓦片拷进共享缓冲区。失败时的错误：`gone`（槽位已经被别的瓦片占了，和自定义协议的 410 一样，
/// 界面重新请求渲染）、`notFound`（槽位越界）、`notAttached`（缓冲区还没有交给页面），或者别的说明。
#[tauri::command]
async fn fetch_tile_shared(
    shell: State<'_, Shell>,
    slot: u32,
    generation: u32,
) -> Result<SharedTile, String> {
    let tiles = shell
        .shared_tiles
        .as_ref()
        .ok_or_else(|| "notAttached".to_owned())?;
    tiles
        .fill(|out| shell.supervisor.read_tile_into(slot, generation, out))
        .map_err(|error| match error {
            FillError::NotAttached => "notAttached".to_owned(),
            FillError::Shm(ShmError::Generation { .. }) => "gone".to_owned(),
            FillError::Shm(ShmError::SlotOutOfRange { .. }) => "notFound".to_owned(),
            FillError::Shm(other) => {
                tracing::warn!("读瓦片失败：{other}");
                other.to_string()
            }
        })
}

/// `magpdf://tile/<槽位>/<代数>`：读共享内存是一次 1 MB 的拷贝，放到后台线程上做，不占窗口的消息循环。
fn tile_protocol(
    ctx: UriSchemeContext<'_, tauri::Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        responder.respond(tile_response(&shell, &request));
    });
}

fn tile_response(shell: &Shell, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    // 只有应用自己的页面能读到像素：别的来源拿不到 CORS 许可，浏览器不会把响应交给它。
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .filter(|origin| shell.origins.iter().any(|allowed| allowed == origin));
    let respond = |status: StatusCode, body: Vec<u8>| {
        let mut builder = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CACHE_CONTROL, "no-store");
        if let Some(origin) = origin {
            builder = builder.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        }
        // 状态码和头都是合法的常量，build 不会失败；真失败了就给一个空的 500。
        builder.body(body).unwrap_or_else(|_| {
            let mut fallback = Response::new(Vec::new());
            *fallback.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            fallback
        })
    };

    if request.method() != Method::GET {
        return respond(StatusCode::METHOD_NOT_ALLOWED, Vec::new());
    }
    let Some((slot, generation)) = parse_tile_path(request.uri().path()) else {
        return respond(StatusCode::NOT_FOUND, Vec::new());
    };
    match shell.supervisor.read_tile(slot, generation) {
        Ok(pixels) => respond(StatusCode::OK, pixels),
        // 槽位已经被别的瓦片占了，或者引擎换了一个：界面重新请求渲染（《接口协议》3.3）。
        Err(ShmError::Generation { .. }) => respond(StatusCode::GONE, Vec::new()),
        Err(ShmError::SlotOutOfRange { .. }) => respond(StatusCode::NOT_FOUND, Vec::new()),
        Err(error) => {
            tracing::warn!("读瓦片失败：{error}");
            respond(StatusCode::INTERNAL_SERVER_ERROR, Vec::new())
        }
    }
}

/// `/tile/<槽位>/<代数>` 里的两个数。
fn parse_tile_path(path: &str) -> Option<(u32, u32)> {
    let mut parts = path.strip_prefix("/tile/")?.split('/');
    let slot = parts.next()?.parse().ok()?;
    let generation = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((slot, generation))
}

/// 打开了共享缓冲区、页面也接好了时，`render.tileReady` 转给界面之前先把这块瓦片拷进一块缓冲区，事件里加上
/// `sharedBuffer: {index, tag}`：界面收到事件就能直接读像素，不用再调命令取（省掉一次命令往返，约 0.9 ms）。
/// 拷不成（没接好、代数已经变了）就原样转发，界面照旧去取。
fn push_tile(shell: &Shell, params: &mut Value) {
    let Some(tiles) = &shell.shared_tiles else {
        return;
    };
    let number = |key: &str| {
        params
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
    };
    let (Some(slot), Some(generation)) = (number("slot"), number("generation")) else {
        return;
    };
    if let Ok(tile) = tiles.fill(|out| shell.supervisor.read_tile_into(slot, generation, out))
        && let Some(object) = params.as_object_mut()
    {
        object.insert("sharedBuffer".to_owned(), json!(tile));
    }
}

/// 把监督者交出来的事件转给界面。
async fn forward_events(app: AppHandle, mut events: UnboundedReceiver<HostEvent>) {
    while let Some(host_event) = events.recv().await {
        let (name, params) = match host_event {
            HostEvent::Engine { method, mut params } => {
                if method == event::RENDER_TILE_READY {
                    push_tile(&app.state::<Shell>(), &mut params);
                }
                if method == event::DOC_SAVED
                    && let Ok(saved) = serde_json::from_value::<DocSaved>(params.clone())
                {
                    let title = app.state::<Shell>().saved(&saved);
                    if let Some(params) = params.as_object_mut() {
                        params.insert("title".to_owned(), json!(title));
                    }
                }
                (method, params)
            }
            HostEvent::Restarting => {
                // 旧的文档编号从这时起作废（[`crate::doc_pin`]）
                app.state::<Shell>().generation.restarting();
                (event::ENGINE_RESTARTING.to_owned(), json!({}))
            }
            HostEvent::Restored { restored } => {
                // 有打开密码的引擎开不出来，用记着的密码补开；补开时引擎又没了就等下一次
                let Some(restored) = app.state::<Shell>().reopen_protected(restored).await else {
                    continue;
                };
                app.state::<Shell>().replace_docs(restored.clone());
                app.state::<Shell>().generation.restored();
                let payload = EngineRestored {
                    doc_ids: restored.iter().map(|doc| doc.doc_id).collect(),
                    docs: restored,
                };
                (event::ENGINE_RESTORED.to_owned(), json!(payload))
            }
            HostEvent::Failed { message } => {
                tracing::error!("引擎重启失败：{message}");
                (
                    event::ENGINE_FAILED.to_owned(),
                    json!(EngineFailed { message }),
                )
            }
        };
        if let Err(error) = app.emit(ENGINE_EVENT, json!({ "method": name, "params": params })) {
            tracing::warn!("事件没有发到界面：{error}");
        }
    }
}

/// 数据目录。默认是 `%LOCALAPPDATA%\MagPDF`（恢复文件、缓存、日志；方案 9.3、13.4）和
/// `%APPDATA%\MagPDF`（模板、组件、设置；方案 10）。设了 `MAGPDF_DATA_DIR` 就都放到它下面，测试用。
pub(crate) struct DataDirs {
    pub(crate) local: PathBuf,
    pub(crate) roaming: PathBuf,
}

impl DataDirs {
    pub(crate) fn locate() -> Self {
        if let Some(root) = std::env::var_os("MAGPDF_DATA_DIR") {
            let root = PathBuf::from(root);
            return Self {
                local: root.join("local"),
                roaming: root.join("roaming"),
            };
        }
        let known = |variable: &str| {
            std::env::var_os(variable)
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("MagPDF")
        };
        Self {
            local: known("LOCALAPPDATA"),
            roaming: known("APPDATA"),
        }
    }
}

/// 界面语言，告诉引擎，也写在诊断包的系统信息里。
pub(crate) const UI_LOCALE: &str = "zh-CN";

/// 引擎的可执行文件：默认和本程序在同一个目录；`MAGPDF_ENGINE_BIN` 可以指到别处（开发时用）。
pub(crate) fn engine_bin() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("MAGPDF_ENGINE_BIN") {
        return Ok(PathBuf::from(path));
    }
    let exe = std::env::current_exe().context("取不到本程序的路径")?;
    let dir = exe.parent().context("本程序的路径没有上级目录")?;
    Ok(dir.join("magpdf-engine.exe"))
}

/// 允许读瓦片的页面来源：发布版是 Tauri 内置的 `tauri.localhost`，开发版另加开发服务器。
fn page_origins(context: &tauri::Context) -> Vec<String> {
    let mut origins = vec![
        "http://tauri.localhost".to_owned(),
        "https://tauri.localhost".to_owned(),
    ];
    if tauri::is_dev()
        && let Some(url) = &context.config().build.dev_url
    {
        origins.push(url.origin().ascii_serialization());
    }
    origins
}

/// 界面端到端测试要经 CDP 连进 WebView2（方案 13.2 第 8 项）。设了 `MAGPDF_WEBVIEW_DEBUG_PORT`
/// 才打开调试端口，窗口启动时也不抢焦点；平时不开，开着的话本机任何程序都能操纵界面。
fn webview_debug_port() -> Option<u16> {
    std::env::var("MAGPDF_WEBVIEW_DEBUG_PORT")
        .ok()?
        .parse()
        .ok()
}

/// 按 `tauri.conf.json` 里的窗口配置开主窗口。窗口在这里建而不是交给 Tauri 自动建，
/// 是因为 WebView2 的环境要自己建（崩溃转储不发给微软，见 [`webview_env`]），调试端口也要按环境变量决定加不加。
fn open_main_window(app: &AppHandle) -> tauri::Result<()> {
    let Some(config) = app.config().app.windows.first() else {
        return Err(tauri::Error::WindowNotFound);
    };
    // `Shell` 在 `run` 里先于窗口托管给 Tauri，这里取得到。
    let origins = app.state::<Shell>().origins.clone();
    // 窗口只显示应用自己的页面。外面的拖放进得来之后，拖一个链接进窗口，浏览器默认是跳过去：整个界面被换掉，
    // 没保存的修改也丢了。页面自己会拦（`useFileDrop.ts`），这里再挡一道，别的原因引起的跳转也一样。
    let allowed = origins.clone();
    let debug_port = webview_debug_port();
    // 和 Tauri 默认给 WebView2 的目录一样（`%LOCALAPPDATA%\MagPDF`）
    let data_dir = app
        .path()
        .app_local_data_dir()
        .inspect_err(|error| tracing::warn!("取不到 WebView2 的数据目录，用它默认的：{error}"))
        .ok();
    let environment = webview_env::create(data_dir.as_deref(), debug_port)?;
    let mut builder = tauri::WebviewWindowBuilder::from_config(app, config)?
        .with_environment(environment)
        // 菜单和右键菜单里的“粘贴”要读系统剪贴板：放行这一种权限，不然 WebView2 会弹框问。窗口里只有应用自己的页面，
        // 只在用户点了粘贴时读
        .enable_clipboard_access()
        .on_navigation(move |url| {
            let own = dropped_files::source_allowed(url.as_str(), &allowed);
            if !own {
                tracing::warn!("拦下了一次跳到别的页面的导航");
            }
            own
        });
    if let Some(port) = debug_port {
        tracing::warn!("WebView2 的远程调试端口开在 {port}，只应在测试时使用");
        // 测试时窗口不抢焦点：在开发机上跑测试，不能把正在用电脑的人的键盘输入截过来。
        builder = builder.focused(false);
    }
    let window = builder.build()?;
    webview_keys::disable_browser_keys(&window);
    // 拖进窗口的 PDF（《用户手册》第 4 节）：只收应用自己的页面发来的，来源和读瓦片的一样。
    dropped_files::attach(&window, origins);
    Ok(())
}

/// 引擎没能启动时给用户看的话。
fn startup_failure(error: &HostError) -> String {
    match error {
        // 《接口协议》第 4 节：协议版本不一致，说明主程序和引擎不是同一次安装的。
        HostError::Protocol { .. } => "安装文件不完整，请重新安装。".to_owned(),
        other => format!("引擎没有启动，MagPDF 无法运行。\n\n{other}"),
    }
}

fn show_fatal(message: &str) {
    tracing::error!("{message}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("MagPDF")
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// 启动引擎、打开命令行给的文档，然后进窗口的消息循环；窗口关掉之后才返回。
pub fn run(open_paths: Vec<PathBuf>) -> Result<()> {
    let context = tauri::generate_context!();
    let dirs = DataDirs::locate();
    let recovery_dir = dirs.local.join("recovery");
    std::fs::create_dir_all(&recovery_dir).context("建不了恢复文件的目录")?;
    std::fs::create_dir_all(&dirs.roaming).context("建不了用户数据目录")?;
    // 恢复文件按主进程的 PID 分开，同时开两个 MagPDF 互不干扰；PID 被系统复用时先清掉上一个进程留下的。
    let recovery = recovery_dir.join(format!("session-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&recovery);
    let leftover = leftover::scan(&recovery_dir, &recovery, leftover::is_running_magpdf);

    // 日志和崩溃转储（方案 13.4）：目录在 main 里已经建好、日志文件已经开了；引擎和任务进程崩溃时往这里写转储
    let log_dir = diagnostics::log_dir_in(&dirs);
    let mut launch = EngineLaunch::new(engine_bin()?, recovery.clone(), env!("CARGO_PKG_VERSION"));
    launch.log_dir = Some(log_dir.clone());
    launch.locale = Some(UI_LOCALE.to_owned());
    launch.user_data_dir = dirs.roaming.to_string_lossy().into_owned();
    launch.cache_dir = dirs.local.to_string_lossy().into_owned();

    // 监督者的后台任务跑在 Tauri 的异步运行时上，和窗口同生共死。
    let (supervisor, events, _) = match tauri::async_runtime::block_on(Supervisor::start(launch)) {
        Ok(started) => started,
        Err(error) => {
            show_fatal(&startup_failure(&error));
            return Err(error).context("引擎没有启动");
        }
    };
    // 偏好设置里和引擎有关的几项：监督者记下来，引擎重启后也按它
    let settings = SettingsFile::load(&dirs.roaming);
    if let Err(error) =
        tauri::async_runtime::block_on(supervisor.configure(settings.engine_config()))
    {
        tracing::warn!("引擎没有接受偏好设置：{error}");
    }
    let print_spool = PrintSpool::new(&dirs.local);
    print_spool.sweep();
    let templates = TemplateLibrary::new(&dirs.roaming, &dirs.local);
    templates.sweep_job_sources();
    templates.sweep_pending();
    // 要在打开命令行给的文档之前读好：打开共享模板时记大小、修改时间
    let stamps = Stamps::load(&recovery_dir, leftover::is_running_magpdf);
    // 没有要恢复的文档：以前记的用不上了
    if leftover.documents.is_empty() {
        stamps.retain(std::iter::empty());
        stamps.discard_previous();
    }
    let shell = Shell {
        supervisor,
        settings,
        docs: Mutex::new(Vec::new()),
        origins: page_origins(&context),
        recovery,
        templates,
        builtin_templates: BuiltinCache::default(),
        shared_tiles: shared_tiles::enabled().then(|| Arc::new(SharedTiles::default())),
        leftover: Mutex::new(leftover),
        exit_confirmed: AtomicBool::new(false),
        close_acknowledged: AtomicBool::new(false),
        chosen_paths: ChosenPaths::default(),
        optimize_paths: ChosenPaths::default(),
        generation: Generation::default(),
        originals: original_image::Written::default(),
        overlay_base: Mutex::new(None),
        log_dir: Some(log_dir),
        last_diagnostics: Mutex::new(None),
        jobs: Jobs::default(),
        print_spool,
        passwords: Passwords::default(),
        held: HeldList::new(&recovery_dir),
        previews: PreviewCache::new(&dirs.local),
        stamps,
        recent: Recent::new(&dirs.local),
        template_changes: tokio::sync::Mutex::new(()),
        app: OnceLock::new(),
    };
    for path in &open_paths {
        // 日志里不记文件名和路径（《工程规范》）。
        if let Err(error) = tauri::async_runtime::block_on(shell.open(path)) {
            tracing::warn!("命令行给的文档没能打开：{error}");
        }
    }

    let app = tauri::Builder::default()
        .manage(shell)
        .manage(StampLibrary::new(&dirs.roaming))
        .register_asynchronous_uri_scheme_protocol(TILE_SCHEME, tile_protocol)
        .on_window_event(on_window_event)
        .invoke_handler(tauri::generate_handler![
            engine_request,
            open_document_dialog,
            recent::recent_documents,
            recent::open_recent,
            recent::recent_document_remove,
            recent::recent_templates,
            choose_save_path,
            save_to_chosen_path,
            settings_get,
            settings_set,
            shortcuts_file::shortcuts_export,
            shortcuts_file::shortcuts_import,
            insert_pages_dialog,
            extract_pages_dialog,
            template_list,
            template_commands::store_template,
            template_commands::template_folders,
            template_commands::template_folder_add,
            template_commands::template_folder_remove,
            template_commands::template_shared_list,
            template_commands::template_preview,
            template_commands::template_update,
            template_commands::template_remove,
            template_commands::template_edit,
            template_commands::template_export,
            template_commands::template_import,
            create_document,
            overlay_pick_base,
            overlay_base_page,
            overlay_create,
            batch_serial,
            split_grid,
            printers_list,
            printer_capabilities,
            printer_properties,
            print_preview,
            print_check,
            print_start,
            print_calibrate,
            printer_remember_offset,
            printer_memories,
            printer_forget,
            export_images,
            export_reveal,
            export_original,
            export_original_reveal,
            choose_optimize_path,
            optimize_save,
            cancel_job,
            acknowledge_close_request,
            confirm_exit,
            open_documents,
            recoverable_documents,
            recover_documents,
            pending_passwords,
            open_with_password,
            cancel_password,
            unlock_document,
            stamp_library::stamp_library_list,
            stamp_library::stamp_library_import,
            stamp_library::stamp_library_read,
            stamp_library::stamp_library_set_password,
            stamp_library::stamp_library_remove,
            tile_transport,
            attach_tile_buffers,
            fetch_tile_shared,
            diagnostics::about_info,
            diagnostics::third_party_licenses,
            diagnostics::diagnostics_preview,
            diagnostics::diagnostics_export,
            diagnostics::reveal_diagnostics,
            diagnostics::log_ui_error,
            manual::open_manual,
            builtin_fonts::builtin_font
        ])
        .setup(move |app| {
            // 之后打开碰到要密码的，发事件告诉界面
            let _ = app.state::<Shell>().app.set(app.handle().clone());
            open_main_window(app.handle())?;
            diagnostics::log_webview_version();
            tauri::async_runtime::spawn(forward_events(app.handle().clone(), events));
            Ok(())
        })
        .build(context)
        .context("窗口没有建起来")?;

    app.run(|app, run_event| {
        if let RunEvent::Exit = run_event {
            let shell = app.state::<Shell>();
            shell.jobs.cancel_all();
            tauri::async_runtime::block_on(shell.supervisor.shutdown());
            // 排着队还没写的最近使用记录写完
            shell.recent.flush();
            // 还没输密码的新草稿（从有密码的模板新建、没答就退出了）删掉；崩溃恢复来的记在恢复清单里，留着
            let mut held_paths = Vec::new();
            for waiting in shell.passwords.drain() {
                if waiting.draft && waiting.recovered.is_none() {
                    shell.templates.discard_draft(&waiting.path);
                }
                if waiting.recovered.is_some() {
                    held_paths.push(waiting.path);
                }
            }
            // 共享模板的打开记录：只有记进恢复清单、下次还要恢复的那几份留着
            shell.stamps.retain(held_paths.iter().map(PathBuf::as_path));
            for doc in shell
                .docs()
                .into_iter()
                .filter(|doc| doc.draft == Some(true))
            {
                shell.templates.discard_draft(Path::new(&doc.path));
            }
            // 正常退出：恢复文件和自动备份都不要了（关窗前已经问过要不要保存）。恢复清单里记着的备份留着
            let held = shell.held.snapshots();
            for snapshot in leftover::documents_in(&shell.recovery)
                .into_iter()
                .filter_map(|(_, snapshot)| snapshot)
                .chain(leftover::stray_snapshots(&shell.recovery))
                .filter(|snapshot| {
                    !held
                        .iter()
                        .any(|h| h.as_os_str().eq_ignore_ascii_case(snapshot.as_os_str()))
                })
            {
                let _ = std::fs::remove_file(snapshot);
            }
            let _ = std::fs::remove_file(&shell.recovery);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_webview_may_only_forward_document_requests() {
        for allowed in [
            "doc.snapshot",
            "doc.close",
            "obj.list",
            "obj.hitTest",
            "edit.transform",
            "edit.explodeForm",
            "edit.setTextFont",
            "text.line",
            "text.checkNumbers",
            "barcode.read",
            "comp.dissolve",
            "comp.placeSeamSeal",
            "font.system",
            "font.document",
            "history.undo",
            "fidelity.check",
            "batch.check",
            "render.tiles",
            "render.cancel",
            "render.region",
        ] {
            assert!(forwardable(allowed), "{allowed}");
        }
        for blocked in [
            "session.hello",
            "session.ping",
            "session.shutdown",
            "doc.open",
            "doc.createBlank",
            "doc.exportTemplate",
            "doc.writeCopy",
            "doc.unlock",
            "obj.imageSource",
            "obj.exportImage",
            "doc.createBuiltin",
            "doc.createOverlay",
            "overlay.basePage",
            "template.builtins",
            "template.inspect",
            "page.extract",
            "batch.prepare",
            "print.preview",
            "print.check",
            "print.calibration",
            "tile.fetch",
            "bench.echo",
            "bench.stall",
        ] {
            assert!(!forwardable(blocked), "{blocked}");
        }
    }

    #[test]
    fn the_webview_may_save_but_not_choose_where() {
        assert!(forwardable("doc.save"));
        assert!(check_params("doc.save", &json!({ "docId": 1 })).is_ok());
        assert!(check_params("doc.save", &json!({ "docId": 1, "mode": "full" })).is_ok());
        let error = check_params("doc.save", &json!({ "docId": 1, "path": "C:\\x.pdf" }))
            .expect_err("界面不能指定路径");
        assert_eq!(error.code, ErrorCode::InvalidArgument.code());
        assert!(check_params("edit.delete", &json!({ "path": "x" })).is_ok());
    }

    #[test]
    fn the_webview_may_insert_blank_pages_but_not_files() {
        let blank = json!({ "docId": 1, "baseVersion": 0, "at": 0,
                            "source": { "blank": { "width": 100, "height": 100 } } });
        assert!(check_params("page.insert", &blank).is_ok());
        let file = json!({ "docId": 1, "baseVersion": 0, "at": 0,
                           "source": { "file": { "path": "C:\\x.pdf" } } });
        let error = check_params("page.insert", &file).expect_err("界面不能指定文件");
        assert_eq!(error.code, ErrorCode::InvalidArgument.code());
        assert!(
            !forwardable("page.extract"),
            "提取总带着路径，走主进程的对话框"
        );
    }

    #[test]
    fn a_builtin_template_is_made_by_the_engine_and_a_user_template_is_copied() {
        for id in ["carton-mark", "warehouse-receipt", "air-cargo", "sorting"] {
            assert_eq!(
                check_new_document(Some(&format!("builtin:{id}")), None).unwrap(),
                NewDocument::Builtin(id)
            );
        }
        assert_eq!(
            check_new_document(Some("1a2b-3c-4d"), None).unwrap(),
            NewDocument::Template("1a2b-3c-4d")
        );
    }

    #[test]
    fn builtin_template_ids_from_the_webview_are_checked() {
        for bad in [
            "builtin:",
            "builtin:Carton",
            "builtin:../x",
            "builtin:a b",
            "builtin:builtin:x",
        ] {
            let error = check_new_document(Some(bad), None).expect_err(bad);
            assert_eq!(error.code, ErrorCode::InvalidArgument.code(), "{bad}");
            assert!(error.message.contains("内置模板"), "{}", error.message);
        }
        // 前缀写成别的样子的，按用户模板编号处理，到模板库那里不合法
        assert_eq!(
            check_new_document(Some("Builtin:carton-mark"), None).unwrap(),
            NewDocument::Template("Builtin:carton-mark")
        );
    }

    #[test]
    fn a_builtin_template_and_a_blank_page_are_not_created_together() {
        let both = check_new_document(
            Some("builtin:carton-mark"),
            Some(blank(mm(100.0), mm(100.0), 1)),
        )
        .expect_err("模板和空白文档不能同时给");
        assert_eq!(both.code, ErrorCode::InvalidArgument.code());
    }

    fn blank(width: f64, height: f64, pages: u32) -> BlankPage {
        BlankPage {
            width,
            height,
            pages,
        }
    }

    /// 毫米换成 pt，和界面传过来之前做的换算一样。
    fn mm(value: f64) -> f64 {
        value * 72.0 / 25.4
    }

    #[test]
    fn a_template_or_a_blank_page_is_created_but_not_both() {
        assert_eq!(
            check_new_document(Some("abc"), None).unwrap(),
            NewDocument::Template("abc")
        );
        let both = check_new_document(Some("abc"), Some(blank(mm(100.0), mm(150.0), 1)))
            .expect_err("模板和空白文档不能同时给");
        assert_eq!(both.code, ErrorCode::InvalidArgument.code());
        assert!(both.message.contains("模板"), "{}", both.message);
    }

    #[test]
    fn neither_a_template_nor_a_blank_page_means_one_a4_page() {
        let NewDocument::Blank {
            width,
            height,
            pages,
        } = check_new_document(None, None).unwrap()
        else {
            panic!("没有模板时应当新建空白文档");
        };
        assert_eq!(pages, 1);
        assert!((width - 595.2756).abs() < 0.001, "{width}");
        assert!((height - 841.8898).abs() < 0.001, "{height}");
    }

    #[test]
    fn blank_pages_are_passed_on_in_points_as_given() {
        let NewDocument::Blank {
            width,
            height,
            pages,
        } = check_new_document(None, Some(blank(283.4646, 425.1969, 3))).unwrap()
        else {
            panic!("应当新建空白文档");
        };
        assert!((width - 283.4646).abs() < 0.001, "{width}");
        assert!((height - 425.1969).abs() < 0.001, "{height}");
        assert_eq!(pages, 3);
    }

    #[test]
    fn blank_page_sides_must_be_between_10_and_5080_mm() {
        // 边界上的值（界面按 mm 填，换成 pt 有舍入误差）算在范围里
        for side in [10.0, 10.1, 100.0, 5079.9, 5080.0] {
            assert!(
                check_new_document(None, Some(blank(mm(side), mm(100.0), 1))).is_ok(),
                "宽 {side} mm"
            );
            assert!(
                check_new_document(None, Some(blank(mm(100.0), mm(side), 1))).is_ok(),
                "高 {side} mm"
            );
        }
        for side in [-5.0, 0.0, 9.9, 9.99, 5080.1, 5081.0, 1.0e9] {
            let width = check_new_document(None, Some(blank(mm(side), mm(100.0), 1)))
                .expect_err("宽度超出范围");
            assert_eq!(
                width.code,
                ErrorCode::InvalidArgument.code(),
                "宽 {side} mm"
            );
            assert!(width.message.contains("宽度"), "{}", width.message);
            let height = check_new_document(None, Some(blank(mm(100.0), mm(side), 1)))
                .expect_err("高度超出范围");
            assert_eq!(
                height.code,
                ErrorCode::InvalidArgument.code(),
                "高 {side} mm"
            );
            assert!(height.message.contains("高度"), "{}", height.message);
        }
    }

    #[test]
    fn blank_page_sides_that_are_not_numbers_are_refused() {
        for side in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(check_new_document(None, Some(blank(side, mm(100.0), 1))).is_err());
            assert!(check_new_document(None, Some(blank(mm(100.0), side, 1))).is_err());
        }
    }

    #[test]
    fn the_largest_blank_side_is_the_pdf_limit() {
        let largest = f64::from(magpdf_ipc::messages::MAX_BLANK_SIDE_PT);
        assert!((mm(MAX_BLANK_SIDE_MM) - largest).abs() < 1e-9);
        assert!(blank_side_in_range(largest));
        assert!(!blank_side_in_range(largest + 0.01));
    }

    #[test]
    fn blank_page_count_must_be_between_1_and_500() {
        for pages in [1, 2, 3, 499, 500] {
            assert!(
                check_new_document(None, Some(blank(mm(100.0), mm(150.0), pages))).is_ok(),
                "{pages} 页"
            );
        }
        for pages in [0, 501, 1000, u32::MAX] {
            let error = check_new_document(None, Some(blank(mm(100.0), mm(150.0), pages)))
                .expect_err("页数超出范围");
            assert_eq!(error.code, ErrorCode::InvalidArgument.code(), "{pages} 页");
            assert!(error.message.contains("页数"), "{}", error.message);
        }
    }

    #[test]
    fn the_webview_sends_blank_pages_as_camel_case_json() {
        let blank: BlankPage =
            serde_json::from_value(json!({ "width": 283.46, "height": 425.2, "pages": 3 }))
                .unwrap();
        assert_eq!(
            blank,
            BlankPage {
                width: 283.46,
                height: 425.2,
                pages: 3
            }
        );
        // 页数缺了、不是整数的不收（反序列化就失败，界面本来也不会这样发）
        assert!(serde_json::from_value::<BlankPage>(json!({ "width": 1, "height": 1 })).is_err());
        assert!(
            serde_json::from_value::<BlankPage>(
                json!({ "width": 100, "height": 100, "pages": 1.5 })
            )
            .is_err()
        );
    }

    #[test]
    fn tile_paths_carry_a_slot_and_a_generation() {
        assert_eq!(parse_tile_path("/tile/3/42"), Some((3, 42)));
        assert_eq!(parse_tile_path("/tile/0/0"), Some((0, 0)));
        for bad in [
            "/",
            "/tile",
            "/tile/3",
            "/tile/3/",
            "/tile/3/42/1",
            "/tile/-1/2",
            "/tile/a/b",
            "/tiles/3/42",
            "/tile/3/4294967296",
        ] {
            assert_eq!(parse_tile_path(bad), None, "{bad}");
        }
    }
}
