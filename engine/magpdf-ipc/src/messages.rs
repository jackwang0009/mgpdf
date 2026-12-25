//! JSON-RPC 2.0 消息（《接口协议》3.1、第 4、7、8 节）。
//!
//! P0 只覆盖 V06 原型用到的消息：会话建立与心跳、渲染瓦片、瓦片取回、引擎重启与恢复、
//! 基准测量用的单程调用和批量往返。字段名用小驼峰。类型由 `ts-rs` 生成到 `packages/protocol`。

use std::fmt;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// 协议版本。不兼容修改时加 1（《接口协议》第 4 节）。
pub const PROTOCOL_VERSION: u32 = 1;

/// 引擎可执行文件的版本号（`session.hello` 返回）。
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 单帧上限 64 MB（《接口协议》3.2）。位图等大数据走共享内存。
pub const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// 图片按 Base64 传输，为协议帧及其余字段留出空间。
pub const MAX_IMAGE_FILE_BYTES: usize = 24 * 1024 * 1024;

/// 任意 JSON 值（`serde_json::Value`）。生成 TypeScript 时写成 `unknown`，参数的具体类型由调用方按方法收窄。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum JsonValue {
    Null,
    Bool(bool),
    /// Keep integers via serde_json::Number; f64 breaks HelloParams.protocol: u32.
    #[ts(as = "f64")]
    Number(serde_json::Number),
    String(String),
    Array(Vec<JsonValue>),
    Object(std::collections::BTreeMap<String, JsonValue>),
}

/// JSON-RPC 请求 ID：按《接口协议》3.1 用 JavaScript 安全整数。
pub type RequestId = u64;

/// JSON-RPC 请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Request {
    pub jsonrpc: JsonRpcTag,
    pub id: RequestId,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<JsonValue>,
}

/// JSON-RPC 响应：`result` 与 `error` 恰有其一。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Response {
    pub jsonrpc: JsonRpcTag,
    pub id: RequestId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

/// JSON-RPC 通知（事件，没有 `id`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Notification {
    pub jsonrpc: JsonRpcTag,
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<JsonValue>,
}

/// 协议中固定写 `"2.0"` 的字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub enum JsonRpcTag {
    #[default]
    #[serde(rename = "2.0")]
    V2,
}

/// 错误对象（《接口协议》第 8 节）：`message` 是可以直接显示给用户的中文。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<JsonValue>,
}

impl RpcError {
    pub fn new(kind: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: kind.code(),
            message: message.into(),
            data: None,
        }
    }
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code, self.message)
    }
}

impl std::error::Error for RpcError {}

/// 定义一组协议里的名字：每个名字一个常量，外加按声明顺序的 `ALL` 表（生成 TypeScript 常量时用）。
macro_rules! names {
    (
        $(#[$meta:meta])*
        pub mod $module:ident {
            $($(#[$item_meta:meta])* $name:ident = $value:literal;)*
        }
    ) => {
        $(#[$meta])*
        pub mod $module {
            $($(#[$item_meta])* pub const $name: &str = $value;)*

            /// 全部名字，按声明顺序：`(常量名, 协议里的名字)`。
            pub const ALL: &[(&str, &str)] = &[$((stringify!($name), $value)),*];
        }
    };
}

/// 定义错误码表：每一行是「变体 = 数值, 协议里的名称, 给用户看的中文说明」。
macro_rules! error_codes {
    ($( $(#[$meta:meta])* $variant:ident = $code:literal, $name:literal, $message:literal; )*) => {
        /// 《接口协议》第 8 节的错误码。
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(i32)]
        pub enum ErrorCode {
            $( $(#[$meta])* $variant = $code, )*
        }

        impl ErrorCode {
            /// 全部错误码，按数值从小到大。
            pub const ALL: &[Self] = &[$(Self::$variant),*];

            /// 《接口协议》第 8 节里的名称，如 `E_PROTOCOL`。
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// 可以直接显示给用户的中文说明。
            pub const fn message(self) -> &'static str {
                match self {
                    $(Self::$variant => $message,)*
                }
            }
        }
    };
}

error_codes! {
    Protocol = 1001, "E_PROTOCOL", "协议版本不符或消息格式错误";
    EngineRestarted = 1002, "E_ENGINE_RESTARTED", "处理过程中引擎重启";
    Cancelled = 1003, "E_CANCELLED", "请求被取消";
    FileNotFound = 2001, "E_FILE_NOT_FOUND", "文件不存在";
    PasswordRequired = 2002, "E_PASSWORD_REQUIRED", "需要打开密码";
    PasswordWrong = 2003, "E_PASSWORD_WRONG", "密码错误";
    FileDamaged = 2004, "E_FILE_DAMAGED", "文件损坏，自动修复也失败";
    Unsupported = 2005, "E_UNSUPPORTED", "不支持的文件";
    /// `data.need` 是缺的那一种（[`PermissionNeed`]），`message` 是写给用户看的原因。
    PermissionDenied = 2006, "E_PERMISSION_DENIED", "作者不允许这样操作";
    WriteFailed = 2007, "E_WRITE_FAILED", "写文件失败";
    SignedFullSave = 2008, "E_SIGNED_FULL_SAVE", "已签名的文档不能完整重写";
    VersionConflict = 3001, "E_VERSION_CONFLICT", "文档已经被别的操作修改";
    ObjectNotFound = 3002, "E_OBJECT_NOT_FOUND", "对象不存在";
    ObjectLocked = 3003, "E_OBJECT_LOCKED", "对象已锁定，不能修改";
    PageOverlayOnly = 3004, "E_PAGE_OVERLAY_ONLY", "页面保真校验未通过，只能叠加内容";
    InvalidArgument = 3005, "E_INVALID_ARGUMENT", "参数不合法";
    /// 瓦片的代数对不上：槽位已被复用（《接口协议》3.3，主进程转成 HTTP 410）。
    /// 《接口协议》第 8 节里还没有这个码，是 V06 原型加的。
    TileGenerationStale = 3006, "E_TILE_GENERATION_STALE", "瓦片已被新内容替换";
    TextNotEditable = 4001, "E_TEXT_NOT_EDITABLE", "文字不能改";
    FontNotEmbeddable = 4002, "E_FONT_NOT_EMBEDDABLE", "字体的许可不允许嵌入";
    /// 《接口协议》第 8 节里还没有这个码：选的字体里没有要写的字，或者系统里没有这款字体。
    FontUnusable = 4003, "E_FONT_UNUSABLE", "这款字体写不了这些字";
    /// 《接口协议》第 8 节里还没有这个码：内容组（Form XObject）不能拆开，`message` 是给用户看的原因。
    FormNotExplodable = 4004, "E_FORM_NOT_EXPLODABLE", "内容组不能拆开";
    CompInvalid = 5001, "E_COMP_INVALID", "组件参数不合法";
    /// 组件是更新版本的 MagPDF 做的（[`ComponentInfo::too_new`]），这一版改不了它的参数。
    CompTooNew = 5002, "E_COMP_TOO_NEW", "这个组件是用更新版本的 MagPDF 做的，需要更新软件才能修改";
    /// 主进程的印章库命令用：设了密码的印章没给密码，或者密码不对。
    SealPassword = 5003, "E_SEAL_PASSWORD", "印章密码错误";
    // 6xxx 是打印（《接口协议》第 8 节）：主进程的打印命令用，任务进程里的失败走 `job.failed`
    PrinterNotFound = 6001, "E_PRINTER_NOT_FOUND", "打印机不存在或离线";
    PrintFailed = 6002, "E_PRINT_FAILED", "打印失败";
    // 7xxx 是任务（《接口协议》第 8 节），识别用 8xxx
    OcrUnavailable = 8001, "E_OCR_UNAVAILABLE", "OCR 模型或运行时不可用";
    OcrBusy = 8002, "E_OCR_BUSY", "已有页面在识别，请稍后再试";
    OcrFailed = 8003, "E_OCR_FAILED", "页面文字识别失败";
    Internal = 9001, "E_INTERNAL", "内部错误";
}

impl ErrorCode {
    pub const fn code(self) -> i32 {
        self as i32
    }
    pub fn error(self) -> RpcError {
        RpcError::new(self, self.message())
    }

    /// 带补充说明的错误（`data` 里放 `detail` 字段，界面的诊断日志用）。
    pub fn error_with(self, detail: impl Into<String>) -> RpcError {
        let mut error = RpcError::new(self, self.message());
        error.data = Some(JsonValue::Object(std::collections::BTreeMap::from([(
            "detail".to_owned(),
            JsonValue::String(detail.into()),
        )])));
        error
    }
}

names! {
    /// 方法名（《接口协议》第 4、6.3 节，加 V06 原型用的测量方法）。
    pub mod method {
        SESSION_HELLO = "session.hello";
        SESSION_PING = "session.ping";
        SESSION_SHUTDOWN = "session.shutdown";
        SESSION_CONFIGURE = "session.configure";
        DOC_OPEN = "doc.open";
        DOC_CREATE_BLANK = "doc.createBlank";
        DOC_EXPORT_TEMPLATE = "doc.exportTemplate";
        /// 主进程用：把一个内置模板做成 PDF 写到草稿路径（《货代业务规则》第 2 节），参数见
        /// [`DocCreateBuiltinParams`]。
        DOC_CREATE_BUILTIN = "doc.createBuiltin";
        /// 主进程用：列出内置模板，没有参数，返回 [`BuiltinTemplate`] 的数组，顺序固定。
        TEMPLATE_BUILTINS = "template.builtins";
        /// 主进程用：看一份 PDF 当模板是什么样（页数、首页尺寸、缩略图、是不是套打），参数见
        /// [`TemplateInspectParams`]，返回 [`TemplatePreview`]。不打开成文档，不改文件。
        TEMPLATE_INSPECT = "template.inspect";
        /// 主进程用：读一份要当套打底图的文件（PDF 或者图片），给出这一页的尺寸和预览图，参数见
        /// [`OverlayBasePageParams`]。不打开成文档。
        OVERLAY_BASE_PAGE = "overlay.basePage";
        /// 主进程用：把底图裁好、校正好尺寸，放进“只显示不打印”的图层，做成一页的 PDF 写到草稿路径，参数见
        /// [`DocCreateOverlayParams`]。
        DOC_CREATE_OVERLAY = "doc.createOverlay";
        DOC_CLOSE = "doc.close";
        /// 主进程用：用权限密码解开作者的限制（方案 9.4），参数见 [`DocUnlockParams`]，返回 [`DocInfo`]。不改文档。
        DOC_UNLOCK = "doc.unlock";
        DOC_SAVE = "doc.save";
        /// 主进程用：把文档现在的样子完整重写成另一份文件，会话不变，参数见 [`DocWriteCopyParams`]。优化保存的快照。
        DOC_WRITE_COPY = "doc.writeCopy";
        DOC_SNAPSHOT = "doc.snapshot";
        OBJ_LIST = "obj.list";
        OBJ_HIT_TEST = "obj.hitTest";
        OBJ_GET = "obj.get";
        /// 不在《接口协议》第 6 节里：一张图整个的样子和现在露出来的是哪一块（裁剪对话框用）。只读，参数见
        /// [`ObjImageCropParams`]。
        OBJ_IMAGE_CROP = "obj.imageCrop";
        /// 主进程用：一张图的原图导出来是什么格式、多大，参数见 [`ObjImageSourceParams`]，返回 [`ImageSource`]。只读。
        OBJ_IMAGE_SOURCE = "obj.imageSource";
        /// 主进程用：把一张图的原图写成文件，参数见 [`ObjExportImageParams`]，返回 [`ImageSource`]。不改文档。
        OBJ_EXPORT_IMAGE = "obj.exportImage";
        /// 不在《接口协议》第 6 节里：点到的文字对象所在的一行（按整行改字用）。只读，参数见 [`TextLineParams`]。
        TEXT_LINE = "text.line";
        /// 把文字改成这样会有哪些字换字体（《交互设计》3.2，编辑框旁边的提示用），参数见 [`TextCheckTextParams`]，
        /// 返回 [`TextCheckTextResult`]。只读：不改文档，不往文档里加字体。
        TEXT_CHECK_TEXT = "text.checkText";
        /// 一页原有文字里校验位不对的箱号、空运单号（方案 11.3），参数见 [`TextCheckNumbersParams`]，返回
        /// [`WrongNumbers`]。只读。
        TEXT_CHECK_NUMBERS = "text.checkNumbers";
        EDIT_TRANSFORM = "edit.transform";
        /// 几组对象各乘各的矩阵，可以在不同的页上，算一步撤销，参数见 [`EditTransformEachParams`]，返回 [`EditResult`]。
        EDIT_TRANSFORM_EACH = "edit.transformEach";
        /// 不在《接口协议》里：原型用一条命令代替 `text.beginEdit`、`text.preview`、`text.commit`。
        EDIT_SET_TEXT = "edit.setText";
        /// 不在《接口协议》里：改一个文字对象的字体、字号（方案 4.1，字符面板用）。
        EDIT_SET_TEXT_FONT = "edit.setTextFont";
        EDIT_SET_STYLE = "edit.setStyle";
        FONT_SYSTEM = "font.system";
        FONT_DOCUMENT = "font.document";
        /// 几页上画东西用到的颜色，连色彩空间（方案 8.5 颜色面板），参数见 [`ColorDocumentParams`]，返回
        /// [`PageColors`] 的数组。只读。
        COLOR_DOCUMENT = "color.document";
        /// 几个对象的填充色、描边色，连色彩空间，参数见 [`ColorObjectsParams`]，返回 [`ObjectColors`] 的数组。只读。
        COLOR_OBJECTS = "color.objects";
        /// 吸管：页面上一个点的颜色（方案 8.4），参数见 [`ColorPickParams`]，返回 [`PickedColor`]。只读。
        COLOR_PICK = "color.pick";
        /// 一个颜色画出来看到的是什么，参数见 [`ColorShowParams`]，返回 [`ColorShown`]。只读。
        COLOR_SHOW = "color.show";
        EDIT_Z_ORDER = "edit.zOrder";
        EDIT_DELETE = "edit.delete";
        /// 把几个对象复制进引擎的剪贴板（全程序一块），参数见 [`ClipboardCopyParams`]，返回 [`ClipboardInfo`]。不改
        /// 文档。
        CLIPBOARD_COPY = "clipboard.copy";
        /// 把剪贴板里的对象粘到一页的最上面，参数见 [`EditPasteParams`]，返回 [`EditPasteResult`]。
        EDIT_PASTE = "edit.paste";
        /// 在同一页上复制几个对象，不动剪贴板，参数见 [`EditDuplicateParams`]，返回 [`EditPasteResult`]。
        EDIT_DUPLICATE = "edit.duplicate";
        /// 把一页上的几个对象编成一组，参数见 [`EditGroupParams`]，返回 [`EditGroupResult`]。
        EDIT_GROUP = "edit.group";
        /// 去掉几个对象最外层的编组，参数见 [`EditUngroupParams`]，返回 [`EditResult`]。
        EDIT_UNGROUP = "edit.ungroup";
        /// 把几个对象拖进、拖出编组，同时放到指定的层级，算一步撤销，参数见 [`EditRegroupParams`]，返回 [`EditResult`]。
        EDIT_REGROUP = "edit.regroup";
        /// 给对象或者编组起名字、锁定，参数见 [`EditSetMetaParams`]，返回 [`EditResult`]。
        EDIT_SET_META = "edit.setMeta";
        /// 不在《接口协议》第 6 节里：原型用它代替 `edit.enterForm`。
        EDIT_EXPLODE_FORM = "edit.explodeForm";
        /// 裁剪一张图（方案 1.1），参数见 [`EditCropImageParams`]，返回 [`EditResult`]。
        EDIT_CROP_IMAGE = "edit.cropImage";
        /// 用一个形状剪切几个对象，或者去掉它们的剪切（方案 4.1），参数见 [`EditSetClipParams`]，返回 [`EditResult`]。
        EDIT_SET_CLIP = "edit.setClip";
        /// 把一张图换成另一张（方案 1.1），参数见 [`EditReplaceImageParams`]，返回 [`EditResult`]。
        EDIT_REPLACE_IMAGE = "edit.replaceImage";
        /// 画一个形状（方案 8.4 的形状工具），参数见 [`EditInsertShapeParams`]，返回 [`CompPlaceResult`]。
        EDIT_INSERT_SHAPE = "edit.insertShape";
        PAGE_ROTATE = "page.rotate";
        /// 把歪着的扫描页转正（方案 6.2 第 1 步），参数见 [`PageDeskewParams`]，返回 [`EditResult`]。
        PAGE_DESKEW = "page.deskew";
        PAGE_SET_CROP_BOX = "page.setCropBox";
        PAGE_DELETE = "page.delete";
        PAGE_INSERT = "page.insert";
        PAGE_MOVE = "page.move";
        PAGE_EXTRACT = "page.extract";
        HISTORY_UNDO = "history.undo";
        HISTORY_REDO = "history.redo";
        HISTORY_LIST = "history.list";
        HISTORY_JUMP = "history.jump";
        COMP_PLACE = "comp.place";
        COMP_PLACE_IMAGE = "comp.placeImage";
        /// 不在《接口协议》第 6 节里：骑缝章（《组件参数定义》4.11）。
        COMP_PLACE_SEAM_SEAL = "comp.placeSeamSeal";
        COMP_UPDATE = "comp.update";
        /// 给字段起名字（套打，方案 10.6），参数见 [`CompSetFieldParams`]，返回 [`EditResult`]。
        COMP_SET_FIELD = "comp.setField";
        /// 设置一页上字段的填写顺序（套打，方案 10.6），参数见 [`CompSetTabOrderParams`]，返回 [`EditResult`]。
        COMP_SET_TAB_ORDER = "comp.setTabOrder";
        /// 解散组件：不再是组件，拆成页面上单独的对象，参数见 [`CompDissolveParams`]，返回 [`CompDissolveResult`]。
        COMP_DISSOLVE = "comp.dissolve";
        /// 读一个对象里的条码；是条码组件的连检查结果（方案 11.4、11.5），参数见 [`BarcodeReadParams`]，返回
        /// [`BarcodeRead`]。只读。
        BARCODE_READ = "barcode.read";
        FIDELITY_CHECK = "fidelity.check";
        /// 按序号批量生成前的检查和预览（《接口协议》6.12）。只读。
        BATCH_CHECK = "batch.check";
        /// 主进程用：再检查一遍，通过了就把文档现在的样子写成任务进程读的模板（《接口协议》6.12）。
        BATCH_PREPARE = "batch.prepare";
        /// 按页面上的空白带推断拆分的网格（《接口协议》6.12）。只读。
        SPLIT_DETECT = "split.detect";
        /// 主进程用：把一页按打印设置排在纸上渲染出来（《接口协议》6.12），参数见 [`PrintLayoutPreviewParams`]。
        PRINT_PREVIEW = "print.preview";
        /// 主进程用：把一页按打印出来的样子渲染出来，找出上面的条码，看扫不扫得出（《接口协议》6.12），参数见
        /// [`PrintLayoutCheckParams`]。只读。
        PRINT_CHECK = "print.check";
        /// 主进程用：按纸张的大小做一页打印校准页（《交互设计》6.4），参数见 [`PrintLayoutCalibrationParams`]，
        /// 没有返回值。
        PRINT_CALIBRATION = "print.calibration";
        OCR_PAGE = "ocr.page";
        OCR_APPLY_LAYER = "ocr.applyLayer";
        OCR_PAGE_KINDS = "ocr.pageKinds";
        OCR_CLEAR_CACHE = "ocr.clearCache";
        OCR_APPLY_LAYERS = "ocr.applyLayers";
        RENDER_TILES = "render.tiles";
        RENDER_CANCEL = "render.cancel";
        RENDER_THUMBNAIL = "render.thumbnail";
        /// 把页面上的一块按给定的分辨率画成 PNG（提取印章用）。只读。
        RENDER_REGION = "render.region";
        /// 不在《接口协议》里：主进程请引擎核对槽位的代数（V06 原型加的，见 V06 报告）。
        TILE_FETCH = "tile.fetch";
        BENCH_ECHO = "bench.echo";
        BENCH_ROUNDTRIP = "bench.roundtrip";
        BENCH_ENGINE = "bench.engine";
        /// 测试用：让引擎的通信循环卡住一段时间。只有带 `--test-hooks` 启动的引擎认它。
        BENCH_STALL = "bench.stall";
    }
}

names! {
    /// 事件名（《接口协议》第 7 节）。
    pub mod event {
        /// 修改命令、撤销或重做成功之后，文档变了。
        DOC_CHANGED = "doc.changed";
        /// 保存完了，参数见 [`DocSaved`]。
        DOC_SAVED = "doc.saved";
        /// 瓦片的像素已写入共享内存，可以取回。
        RENDER_TILE_READY = "render.tileReady";
        /// 一页的保真校验有了结论，参数见 [`FidelityResult`]。
        FIDELITY_RESULT = "fidelity.result";
        ENGINE_BUSY = "engine.busy";
        /// 主进程发：引擎没了，正在重启。在途的请求会以 `E_ENGINE_RESTARTED` 结束。
        ENGINE_RESTARTING = "engine.restarting";
        /// 主进程发：新引擎已经就绪，参数见 [`EngineRestored`]。
        ENGINE_RESTORED = "engine.restored";
        /// 主进程发：引擎连续几次都没能重新拉起来，参数见 [`EngineFailed`]。
        /// 《接口协议》里还没有这个事件。
        ENGINE_FAILED = "engine.failed";
        /// 主进程发：任务进程做完了几张，参数见 [`JobProgress`]。
        JOB_PROGRESS = "job.progress";
        /// 主进程发：任务做完了，结果已经打开，参数见 [`JobDone`]。
        JOB_DONE = "job.done";
        /// 主进程发：任务失败或者取消了，参数见 [`JobFailed`]。
        JOB_FAILED = "job.failed";
    }
}

// ---- session ----

/// `session.hello` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HelloParams {
    pub protocol: u32,
    pub app_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    pub user_data_dir: String,
    pub cache_dir: String,
    /// 主进程生成的会话 ID，共享内存名为 `Local\MagPDF-<会话 ID>-tiles`。
    pub session_id: String,
    /// 恢复文件路径；为空表示本次会话不做崩溃恢复。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_file: Option<String>,
}

/// `session.configure`：主进程把偏好设置里和引擎有关的几项告诉引擎（《文件私有数据格式规范》9.6 的
/// `editor.historyLimit`、`editor.recoveryIntervalSec`）。没给的不变；引擎重启后主进程再发一次。应答 `true`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConfigureParams {
    /// 每份文档最多记几步撤销（1–1000）。已经超出的最早几步丢掉。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_limit: Option<u32>,
    /// 有没保存的修改时，每隔多少秒写一份自动备份（10–86400）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_interval_sec: Option<u32>,
}

/// `session.hello` 的返回值。`protocol` 是引擎认识的协议版本，主进程据此判断兼容性。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HelloResult {
    pub protocol: u32,
    pub engine_version: String,
    pub pdfium_revision: String,
    pub capabilities: Vec<String>,
    /// 本进程的 PID（恢复演示里用来结束进程）。
    pub pid: u32,
    /// 引擎启动时按恢复文件重新打开的文档。主进程据此向界面发 `engine.restored`（方案 9.3）；
    /// 文档的 `docId` 是新分配的，界面要丢掉旧快照重新拉取。
    #[serde(default)]
    pub restored: Vec<DocInfo>,
}

/// `session.ping` 的参数与返回值（同一结构）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PingParams {
    /// 主进程的单调时钟毫秒数，引擎原样回传（用来观察监控延迟）。
    pub t: u64,
}

/// `session.ping` 的返回值。
pub type PingResult = PingParams;

// ---- 文档 ----

/// `doc.open` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocOpenParams {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// 从这份自动备份打开（方案 9.3：上次没有正常退出时没保存的修改），文档的路径仍记作 `path`，
    /// 保存时存回 `path`。只有主进程用（恢复上次的文档时）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub draft: Option<bool>,
}

/// 文档信息（《接口协议》5.3 的子集）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocInfo {
    pub doc_id: u32,
    pub path: String,
    pub title: String,
    pub version: u32,
    pub page_count: u32,
    /// 第一页在缩放 1.0 下的尺寸（pt）。
    pub page_width: f32,
    pub page_height: f32,
    /// 有没保存的修改：从自动备份恢复的文档打开时就是这样（方案 9.3）；界面重新加载之后接回来的文档也看它。
    #[serde(default)]
    pub unsaved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub draft: Option<bool>,
    /// 已签名：只能增量保存（方案 9.2），不能优化保存。没签名时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub signed: Option<bool>,
    /// 文件加了密：不能优化保存（读写层不解密）。没加密时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub encrypted: Option<bool>,
    /// 作者限制了这份文档（方案 9.4）。没有限制的（没加密、用权限密码打开的、已经用权限密码解开的）省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub permissions: Option<DocPermissions>,
    /// 开着的是模板本身（“编辑模板”）：主进程按路径认出来填上，引擎从不填。不是模板时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub template: Option<DocTemplate>,
    /// 文件带着无障碍标签（目录里有 `/StructTreeRoot`）：改了对象以后标签可能对不上，存盘时界面说一声。没有时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tagged: Option<bool>,
    /// 文件里有能填的表单域（打印对话框的“仅表单域内容”照它亮）。没有时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub form_fields: Option<bool>,
}

/// 开着的这份文档是哪个模板（[`DocInfo::template`]）：存盘就是改模板。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocTemplate {
    /// 模板的名称。
    pub name: String,
    /// 在共享文件夹里：改了别的同事用到的也变。
    pub shared: bool,
}

/// 作者许可的操作（ISO 32000-1 表 22，照 PDFium 说的），`true` 是许可。至少有一项不许可时才有这个结构。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocPermissions {
    /// 修改内容（第 4 位）：对象、组件、识别文字层。
    pub modify: bool,
    /// 插入、删除、移动、旋转、裁剪页面（第 11 位，或者第 4 位）。
    pub assemble: bool,
    /// 复制内容（第 5 位）：复制、剪切到剪贴板，导出为图片、导出原图、提取印章、拆分、提取页面，插进别的文档。
    pub copy: bool,
    pub print: PrintPermission,
}

/// 作者许可怎样打印（第 3、12 位）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PrintPermission {
    /// 不许打印。
    None,
    /// 只许低质量打印：按 150 dpi 作为图像打印。
    Low,
    Full,
}

/// 一个操作要作者许可的是哪一种：2006 `E_PERMISSION_DENIED` 的 `data.need`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PermissionNeed {
    Modify,
    Assemble,
    Copy,
    Print,
}

impl DocPermissions {
    /// 什么都许可：没加密的、用权限密码打开的、解开了的。
    pub const ALL: Self = Self {
        modify: true,
        assemble: true,
        copy: true,
        print: PrintPermission::Full,
    };

    /// 这一种能不能做。只许低质量打印也算能打。
    pub fn allows(&self, need: PermissionNeed) -> bool {
        match need {
            PermissionNeed::Modify => self.modify,
            PermissionNeed::Assemble => self.assemble,
            PermissionNeed::Copy => self.copy,
            PermissionNeed::Print => self.print != PrintPermission::None,
        }
    }

    /// 按先后查 `needs`，缺哪一种就按它报 2006。
    pub fn require(&self, needs: &[PermissionNeed]) -> Result<(), RpcError> {
        match needs.iter().find(|&&need| !self.allows(need)) {
            Some(need) => Err(need.denied()),
            None => Ok(()),
        }
    }
}

impl DocInfo {
    /// 这份文档许不许做要 `needs` 的事：主进程弹对话框、起任务之前查的就是它（引擎那边还会再查一遍）。
    pub fn require(&self, needs: &[PermissionNeed]) -> Result<(), RpcError> {
        self.permissions
            .map_or(Ok(()), |permissions| permissions.require(needs))
    }
}

impl PermissionNeed {
    /// 不许做这一种时给用户看的话。引擎和主进程都从这里拿，不各写一份。
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Modify | Self::Assemble => "作者不允许修改这份文档",
            Self::Copy => "作者不允许复制这份文档的内容",
            Self::Print => "作者不允许打印这份文档",
        }
    }

    /// 2006 `E_PERMISSION_DENIED`：`message` 是 [`Self::reason`]，`data.need` 是这一种。
    pub fn denied(self) -> RpcError {
        let mut error = RpcError::new(ErrorCode::PermissionDenied, self.reason());
        error.data = serde_json::from_value(serde_json::json!({ "need": self })).ok();
        error
    }
}

/// `doc.unlock` 的参数，只有主进程能发。密码不对、对的是打开密码而不是权限密码，都报 2003。
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocUnlockParams {
    pub doc_id: u32,
    pub owner_password: String,
}

/// 不写出密码，免得进日志。
impl fmt::Debug for DocUnlockParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocUnlockParams")
            .field("doc_id", &self.doc_id)
            .finish_non_exhaustive()
    }
}

/// `doc.createBlank` 一次最多建多少页。
pub const MAX_BLANK_PAGES: u32 = 500;

/// 空白页一边的上限（pt）：ISO 32000-1 附录 C 规定 PDF 页面的边长不超过 14400 个单位（5080 mm）。
pub const MAX_BLANK_SIDE_PT: f32 = 14_400.0;

/// 主进程在自己的草稿目录生成空白 PDF：`pages` 页，每页都是 `width`×`height`（pt）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocCreateBlankParams {
    pub path: String,
    pub width: f32,
    pub height: f32,
    /// 页数，1 到 [`MAX_BLANK_PAGES`]；省略时一页，老的调用不用改。
    #[serde(default = "default_blank_pages")]
    pub pages: u32,
}

fn default_blank_pages() -> u32 {
    1
}

/// 主进程把文档的当前状态写到模板库，不改变它的路径、保存状态和历史。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocExportTemplateParams {
    pub doc_id: u32,
    pub path: String,
}

/// 看一份 PDF 当模板是什么样（`template.inspect`）。`path`、`docId` 只给一个：`path` 是磁盘上的一份 PDF（导入的文件、
/// 共享文件夹里的模板），有打开密码的报 `E_PASSWORD_REQUIRED`；`docId` 是开着的文档现在的样子（编辑模板存盘之后
/// 更新模板库里记的页数和缩略图）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateInspectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePreview {
    pub page_count: u32,
    pub page_width: f32,
    pub page_height: f32,
    pub thumbnail: Option<String>,
    /// 套打模板：文档里有套打底图（方案 10.6）。以前存的模板没有这一项，算不是。
    #[serde(default)]
    pub overlay: bool,
}

// ---- 内置模板（方案 11.7，《货代业务规则》第 2 节）----
//
// 内置模板不是预先做好的 PDF，是编进引擎的一份定义（`assets/templates/labels/*.json`），新建的时候由引擎现做：
// 文本组件里有中文的行要嵌系统字体的子集，现做就和用户自己一个个放组件是同一条路。两个方法都只有主进程能调。

/// 一个内置模板（引擎方法 `template.builtins` 返回它的数组）。`id` 是模板自己的名字（如 `carton-mark`），
/// 主进程交给界面时前面加 `builtin:`。缩略图是第一页。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinTemplate {
    pub id: String,
    pub name: String,
    pub category: String,
    #[serde(flatten)]
    pub preview: TemplatePreview,
}

/// 引擎方法 `doc.createBuiltin` 的参数：把内置模板 `id` 做成 PDF 写到 `path`（主进程的草稿路径）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocCreateBuiltinParams {
    pub path: String,
    pub id: String,
}

// ---- 套打（方案 10.6，《文件私有数据格式规范》第 6 节）----
//
// 底图是空白单据的扫描件或 PDF 的一页，放在页面最底下、锁定，在“只显示不打印”的可选内容组里。底图只在新建的时候
// 做一次：裁剪、校正尺寸都在对话框里定好，再一次写进新文档，之后不能改。对象摘要里用 [`ObjectSummary::backdrop`]
// 标出来（不叫 overlay，免得和 [`Fidelity::OverlayOnly`]“只能叠加内容”混）。

/// 预览图长边最多多少像素。
pub const OVERLAY_PREVIEW_MAX_SIDE: u32 = 4000;

/// 引擎方法 `overlay.basePage` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayBasePageParams {
    pub path: String,
    /// 第几页（从 0 数）。图片只有第 0 页。
    pub page: u32,
    /// 预览图长边的像素数，1 到 [`OVERLAY_PREVIEW_MAX_SIDE`]。
    pub max_side: u32,
}

/// 要当底图的那一页（引擎方法 `overlay.basePage` 的返回值，主进程原样交给界面）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OverlayBasePage {
    /// 文件一共几页，图片是 1。
    pub page_count: u32,
    /// 这是第几页（从 0 数）。
    pub page: u32,
    /// 显示出来的宽、高（pt）：按页面旋转、可见区域算好。
    pub page_width: f32,
    pub page_height: f32,
    /// 尺寸是猜的：图片文件里没有写分辨率（或者写的是没有意义的默认值），先按长边 297 mm 算。界面提醒用户校正。
    pub size_guessed: bool,
    /// 预览图的像素宽、高。
    pub width: u32,
    pub height: u32,
    /// 预览图，PNG 的 Base64。
    pub png: String,
}

/// 用户在系统对话框里选的底图（主进程命令 `overlay_pick_base` 的返回值）。路径留在主进程手里，界面只知道文件名。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OverlayBase {
    /// 文件名，不带目录。
    pub name: String,
    /// 第一页。
    pub first: OverlayBasePage,
}

/// 底图怎么取：哪一页、留下哪一块、放大多少。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OverlayBaseCut {
    /// 第几页（从 0 数）。
    pub page: u32,
    /// 留下的那一块 `[x, y, 宽, 高]`（pt）：显示出来的页面，左上角为原点，y 向下，校正尺寸之前。
    pub crop: [f32; 4],
    /// 尺寸校正：实际长度是文件里长度的几倍，1 是不校正。新文档的页面是裁剪之后的宽、高乘上它。
    pub scale: f32,
}

/// 引擎方法 `doc.createOverlay` 的参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocCreateOverlayParams {
    /// 写到哪里（主进程的草稿路径）。
    pub path: String,
    /// 底图文件。
    pub source: String,
    #[serde(flatten)]
    pub cut: OverlayBaseCut,
}

/// `doc.open` 的返回值。
pub type DocOpenResult = DocInfo;

/// 保存方式（《接口协议》6.1、方案 9.1、9.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SaveMode {
    /// 增量保存：原文件的字节不动，改过的对象追加在末尾。写不了增量时（加了密的、新建的文档）没签名的
    /// 退回完整重写，签了名的报 `E_SIGNED_FULL_SAVE`。
    Incremental,
    /// 完整重写，去掉没有引用的对象。已签名的文档报 `E_SIGNED_FULL_SAVE`。
    Full,
}

/// `doc.save` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocSaveParams {
    pub doc_id: u32,
    /// 省略时：已签名的文档按 `incremental`（方案 9.2），别的按 `full`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SaveMode>,
    /// 另存为的目标；省略时存回打开的文件。只有主进程能给（另存为的对话框由主进程弹），界面发来的
    /// 请求带了它，主进程按参数不合法拒绝。存好之后文档的路径换成它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `doc.save` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocSaveResult {
    /// 存到了哪里。
    pub path: String,
    /// 文件名，界面的标签页用。
    pub title: String,
    /// 写出的字节数。
    pub bytes: u64,
    /// 去掉的没有引用的对象个数。
    pub dropped: u32,
    /// 实际是怎么存的（要增量保存、写不了增量时会退回完整重写）。
    pub mode: SaveMode,
}

/// `doc.writeCopy` 的参数。只有主进程能发。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocWriteCopyParams {
    pub doc_id: u32,
    /// 写到哪里（完整路径）。不能是正开着的文档。
    pub path: String,
}

/// `doc.writeCopy` 的返回值。已签名的文档报 `E_SIGNED_FULL_SAVE`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocWriteCopyResult {
    /// 写出的字节数。
    pub bytes: u64,
}

/// `doc.saved` 事件的参数（《接口协议》第 7 节）。另存为之后 `path`、`title` 是新的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocSaved {
    pub doc_id: u32,
    pub path: String,
    pub title: String,
    pub mode: SaveMode,
    /// 存的是第几版：界面拿它和自己知道的版本比，存完之后又改过的话仍然算没保存。
    pub version: u32,
}

/// `doc.snapshot` 的参数（《接口协议》6.1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocSnapshotParams {
    pub doc_id: u32,
    /// 只要这几页，按给出的顺序返回，并带上每页的 `rotate` 和 `cropBox`。
    /// 省略时返回全部页面，只有编号和显示尺寸：取旋转和可见区域要加载页面（解析内容流），
    /// 几百页的文档不能在打开时全做一遍。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_ids: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OcrLanguage {
    #[default]
    Mixed,
    English,
}

/// 识别文档某一页的当前画面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrPageParams {
    pub doc_id: u32,
    pub page_id: u32,
    pub language: OcrLanguage,
}

/// 一行识别结果。quad 是以可见页面左上角为原点的四点框（pt，y 向下）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrResultLine {
    pub text: String,
    pub quad: [[f32; 2]; 4],
    pub confidence: f32,
    pub low_confidence: bool,
    /// 每个字沿着这一行从哪到哪：0 是行首那条边（第一点到第四点），1 是行尾那条边。和 `text` 的字符（Unicode
    /// 码位，空格也算）一一对应，从小到大、不重叠。定不出位置时是空的，按整行处理。
    pub chars: Vec<[f32; 2]>,
    /// 把握不大的字在 `text` 里是第几个（码位，从 0 起），从小到大。
    pub low_chars: Vec<u32>,
}

/// 扫描页版面上的一块（方案 6.2 第 3 步），按读的先后排。`lines` 都是行在 [`OcrPageResult::lines`] 里的下标。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum OcrBlock {
    /// 一段文字：一行，或者接着读的几行。
    Paragraph {
        lines: Vec<u32>,
        /// 各行接成一段的文字：汉字之间直接相连，西文单词之间补一个空格。
        text: String,
    },
    /// 画了表格线的表格。
    Table(OcrTable),
}

/// 一张表格。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrTable {
    /// 外框，坐标和点的顺序同 [`OcrResultLine::quad`]。
    pub quad: [[f32; 2]; 4],
    pub rows: u32,
    pub columns: u32,
    /// 按行、再按列排；合并的格子只出现一次，占的位置不重叠，合起来正好铺满 `rows` × `columns`。
    pub cells: Vec<OcrTableCell>,
}

/// 表格里的一格。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrTableCell {
    /// 左上角在第几行、第几列，从 0 起。
    pub row: u32,
    pub column: u32,
    /// 占几行、几列，至少是 1。
    pub row_span: u32,
    pub column_span: u32,
    pub quad: [[f32; 2]; 4],
    /// 这一格里的行，按读的先后；空格子是空的。
    pub lines: Vec<u32>,
    /// 这一格的文字，几段之间换行（`\n`）。
    pub text: String,
}

/// 印章的形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OcrStampShape {
    Round,
    Oval,
    Rectangle,
}

/// 印泥的颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OcrStampInk {
    Red,
    Blue,
}

/// 扫描页上盖着的一个印章。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrStamp {
    /// 包住印章的框，坐标和点的顺序同 [`OcrResultLine::quad`]。
    pub quad: [[f32; 2]; 4],
    pub shape: OcrStampShape,
    pub ink: OcrStampInk,
    /// 印章里的字（用印泥盖上去的行），不在任何一个 [`OcrBlock`] 里。被印章压住的正文不算。
    pub lines: Vec<u32>,
}

/// 识别时的文档版本，用于识别过程中页面变化后的校验。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrPageResult {
    pub doc_id: u32,
    pub page_id: u32,
    pub version: u32,
    pub language: OcrLanguage,
    pub lines: Vec<OcrResultLine>,
    /// 版面：段落和表格，按读的先后。`lines` 里的每一行恰好在一个段落、一个格子或者一个印章里。
    pub blocks: Vec<OcrBlock>,
    /// 页面上的印章，从上到下。
    pub stamps: Vec<OcrStamp>,
    /// 结果取自识别缓存（这一页的图像以前用同样的模型识别过），没有重新识别。
    pub cached: bool,
    /// 这一页看起来放倒了：照现在显示的样子再顺时针转这么多度（90、180、270）就正了。正着的、定不下来的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub turn: Option<u16>,
    /// 转正以后还歪多少度，顺时针歪是正的，两位小数。不到 0.3°、超过 15°、定不下来的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skew: Option<f32>,
}

/// `ocr.clearCache` 的结果：删掉了几个缓存文件、多少字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrClearCacheResult {
    pub files: u32,
    pub bytes: u64,
}

/// 文字层里的一行：识别出的文字和它在页面上的四点框（同 [`OcrResultLine`]，以可见页面左上角为原点，
/// pt，y 向下；左上、右上、右下、左下）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrLayerLine {
    pub text: String,
    pub quad: [[f32; 2]; 4],
    /// 每个字沿着这一行从哪到哪（同 [`OcrResultLine::chars`]）：给了就把看不见的字放在图上那个字的位置，不给就按
    /// 整行拉伸。个数和 `text` 的字符数对不上、数不合法时按没给处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub chars: Option<Vec<[f32; 2]>>,
}

/// 把识别结果写成一页的 OCR 文字层（方案 6.2 第 4 步）。是一步可以撤销的修改，应答 [`EditResult`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrApplyLayerParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_id: u32,
    /// 识别用的语言，写进文字层的 `/Lang`。
    pub language: OcrLanguage,
    pub lines: Vec<OcrLayerLine>,
}

/// 几页的 OCR 文字层一起写（保存时自动写入文字层，方案 6.2 第 5 步）：合起来是一步可以撤销的修改，
/// 应答 [`EditResult`]。有一页写不了就都不写。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrApplyLayersParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub pages: Vec<OcrPageLayer>,
}

/// [`OcrApplyLayersParams`] 里的一页。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrPageLayer {
    pub page_id: u32,
    pub language: OcrLanguage,
    pub lines: Vec<OcrLayerLine>,
}

/// 问这几页是不是扫描页（方案 6.1）。界面拿它决定后台自动识别哪些页，一次问一批，免得长时间占着 PDFium 线程。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrPageKindsParams {
    pub doc_id: u32,
    pub page_ids: Vec<u32>,
}

/// 一页是不是扫描页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum OcrPageKind {
    /// 普通页面：有看得见的文字，或者图像没有盖住大半页
    Regular,
    /// 扫描页，没有文字层
    Scan,
    /// 扫描页，已经有看不见的文字层（别的软件 OCR 过，或者 MagPDF 写过 OCR 文字层）
    ScanWithText,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrPageKindEntry {
    pub page_id: u32,
    pub kind: OcrPageKind,
}

/// 按请求里的顺序。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OcrPageKindsResult {
    pub pages: Vec<OcrPageKindEntry>,
}

/// 页面面板的缩略图（《接口协议》6.3 `render.thumbnail`）。缩略图放进 `width` × `height` 的框里，保持页面的
/// 比例。PDFium 线程空闲时才画，排在瓦片后面（方案 3.3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderThumbnailParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// 框的宽度，像素，1–1024。
    pub width: u32,
    /// 框的高度，像素，1–1024。
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderThumbnailResult {
    pub page_id: u32,
    /// 缩略图的实际像素宽高。
    pub width: u32,
    pub height: u32,
    /// PNG，Base64。
    pub png: String,
}

/// `render.region` 的分辨率下限、上限，每英寸像素。
pub const RENDER_REGION_DPI_MIN: u32 = 36;
pub const RENDER_REGION_DPI_MAX: u32 = 1200;
/// `render.region` 画出来的图最多多少像素（宽 × 高）。
pub const RENDER_REGION_MAX_PIXELS: u32 = 16_000_000;

/// 把页面上的一块画成 PNG（`render.region`，从扫描页里提取印章用，方案 11.6）。只读，不改文档、不改版本号。
/// 画的是页面显示出来的样子：含批注、按 `/Rotate` 转好，白底不透明。PDFium 线程空闲时才画，和 `render.thumbnail` 排在一起。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct RenderRegionParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// 要画的那一块 `[left, bottom, right, top]`（PDF 用户空间，和 `obj.list` 的 `bbox` 一样）。伸出页面可见区域的
    /// 部分裁掉；裁完宽或高不到 1 pt 按参数不合法拒绝。
    pub rect: [f32; 4],
    /// 分辨率，每英寸像素，[`RENDER_REGION_DPI_MIN`]–[`RENDER_REGION_DPI_MAX`]。画出来超过
    /// [`RENDER_REGION_MAX_PIXELS`] 像素时按参数不合法拒绝，由界面调低。
    pub dpi: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderRegionResult {
    pub page_id: u32,
    /// 实际画的那一块（裁到页面可见区域之后），写法同参数里的 `rect`。
    pub rect: [f32; 4],
    /// 图的像素宽高（显示方向：页面转了 90° 的话，宽对应的是用户空间的高）。
    pub width: u32,
    pub height: u32,
    /// PNG，Base64。
    pub png: String,
}

/// 页面的保真校验状态（《接口协议》5.3、方案 2.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum Fidelity {
    /// 还没有校验。页面显示之后，引擎在空闲时校验，结论经 `fidelity.result` 推送。
    Pending,
    /// 可以修改原有对象。
    Ok,
    /// 只能叠加内容（新增对象、在上面覆盖），不能修改原有对象。
    OverlayOnly,
}

/// 页面信息（《接口协议》5.3 `PageInfo` 的子集）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageInfo {
    /// 页面在会话内的编号，页面删除、重排之后不变（打开时等于页序号）。
    pub page_id: u32,
    pub index: u32,
    /// 显示宽度（pt），已经按页面旋转换好宽高。
    pub width: f32,
    /// 显示高度（pt）。
    pub height: f32,
    /// 现在知道的保真校验状态。查快照不会触发校验。
    pub fidelity: Fidelity,
    /// `fidelity` 为 `overlayOnly` 时的原因，给技术支持看的；给用户看的说法由界面统一写。`read_only` 时是写给用户
    /// 看的一句话，可以直接显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_reason: Option<String>,
    /// 为 `true` 时这一页连添加内容都不行（`fidelity` 仍是 `overlayOnly`），转页面、裁剪、改页序照样能做。
    /// 可以的省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_only: Option<bool>,
    /// 页面的 `/Rotate`：0、90、180、270。只有按 `pageIds` 请求时才有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotate: Option<u16>,
    /// 页面的可见区域 `[left, bottom, right, top]`（PDF 用户空间，未经旋转）：CropBox 与 MediaBox 的交集，
    /// 角点已经按大小排好。界面用它和 `rotate` 把对象坐标换算成显示坐标（《接口协议》3.1）。
    /// 只有按 `pageIds` 请求时才有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop_box: Option<[f32; 4]>,
}

/// `doc.snapshot` 的返回值。原型只给页面列表；对象用 `obj.list` 按页取。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocSnapshot {
    pub version: u32,
    pub pages: Vec<PageInfo>,
}

/// `doc.close` 的参数（《接口协议》6.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocCloseParams {
    pub doc_id: u32,
    /// 放弃未保存的修改。原型还没有修改命令，这个字段暂时不起作用。
    #[serde(default)]
    pub discard: bool,
}

// ---- 对象查询（《接口协议》6.4）----

/// 页面对象的种类（《接口协议》5.3 `ObjectSummary.kind` 的子集）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ObjectKind {
    Text,
    Path,
    Image,
    Shading,
    Form,
    Unknown,
}

/// 对象所在的一个编组。同一页上 `id` 一样的对象是同一组，不要求上下挨着。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GroupInfo {
    /// 这一组在页上的标识，8 位小写十六进制，存在文件里。别的页上可能有一样的，不是同一组。
    pub id: String,
    /// 用 `edit.setMeta` 起的名字，没起过时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// 整组锁着时为 true，否则省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub locked: Option<bool>,
}

/// 对象摘要（《接口协议》5.3 的子集）。几何量用 PDF 用户空间，单位 pt。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ObjectSummary {
    /// 会话内稳定的对象编号：编辑后不变，删除后不复用。
    pub id: u64,
    pub kind: ObjectKind,
    /// 包围盒 `[left, bottom, right, top]`。PDFium 给不出来时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f32; 4]>,
    /// 页内层级，0 在最下面。
    pub z: u32,
    /// 锁定的对象不能改，改它的命令报 `E_OBJECT_LOCKED`（填组件的内容、起名字、解锁不算）。套打底图
    /// （[`Self::backdrop`]）总是锁定的；别的是用 `edit.setMeta` 锁的：对象自己锁着，或者在锁着的编组里。
    pub locked: bool,
    /// 用 `edit.setMeta` 起的名字，没起过时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// 所在的编组，从最外层到最里层；不在编组里时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub groups: Option<Vec<GroupInfo>>,
    /// 在画布上点选、框选时算不算数（方案 4.3）：不可见文字、完全透明的对象、铺满页面的白色底块为 false。
    /// 这些对象仍然列出来，可以在图层面板里选中。《接口协议》5.3 里还没有这个字段：界面在本地按包围盒
    /// 做命中测试（悬停时每帧都要查，不能每次都问引擎），所以要引擎把这条规则的结果一起给出来。
    pub pickable: bool,
    /// 本次会话里新加的对象（组件）。只能叠加内容的页上原有的对象不能改，新加的可以。
    /// 《接口协议》5.3 里还没有这个字段。
    pub added: bool,
    /// 对象是组件时的类型和参数。《接口协议》5.3 的 `comp` 是 `{type, summary, hashOk, checks}`，
    /// 原型只给类型和参数（见第 12 节）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comp: Option<ComponentInfo>,
    // 由组件面板置入的图片信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub image: Option<ImageInfo>,
    /// MagPDF 写的 OCR 文字层（`/Role (OCRText)`）时为 true，否则省略。《接口协议》5.3 里还没有这个字段。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ocr_text: Option<bool>,
    /// 套打底图（方案 10.6）时为 true，否则省略：只在屏幕上显示，打印时不输出；锁定，画布上点不中。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backdrop: Option<bool>,
    /// 用 `edit.setMeta` 设成不打印的对象为 true，否则省略：屏幕上照常显示、能改，打印（预览、打印前检查）时不输出，存成
    /// 文件后别的阅读器打印时也不输出。套打底图不给这一项（见 `backdrop`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub no_print: Option<bool>,
    /// 裁剪过的图（`edit.cropImage`，或者别的软件裁的）为 true，否则省略。这时 `bbox` 是露出来的那一块。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cropped: Option<bool>,
    /// 有剪切路径（`edit.setClip`，或者文件里原来就有的）时为 true，否则省略；裁剪过的图也算。这时 `bbox` 是露出来的
    /// 那一块（剪切外框以内的部分）；一点都露不出来的给整个对象的外框，`pickable` 为 false。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub clipped: Option<bool>,
    /// 形状工具画的图形，描边伸出 `bbox` 外面多少（pt）：这时 `bbox` 是图形本身的外框，不含线宽。点选、估算画出来的
    /// 范围时四边各放大这么多。别的对象省略，`bbox` 已经包着描边。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outset: Option<f32>,
    /// 斜着放的条码（转过的角度不是 90° 的整数倍）为 true，否则省略：按页面方向单向拉长它就斜了、扫不出来，引擎不收，
    /// 界面只让等比缩放。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tilted: Option<bool>,
    /// 所在的 PDF 图层（可选内容组）的名字，不在图层里的省略。几层图层套着时是最里面那一层。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub layer: Option<String>,
}

/// 裁剪之后露出来的部分，宽、高都不能小于这么多（mm）。
pub const IMAGE_CROP_MIN_MM: f32 = 1.0;

/// `obj.imageCrop` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ObjImageCropParams {
    pub doc_id: u32,
    /// 那张图的编号。
    pub id: u64,
}

/// `obj.imageCrop` 的返回值：整张图（连已经裁掉的部分）正着看的样子，和现在露出来的是哪一块。
///
/// “正着看”是按页面显示出来的方向把图摆正：矩阵里的翻转、旋转和页面的 `/Rotate` 都由引擎消化掉了。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImageCropInfo {
    /// 整张图，PNG 的 Base64。长边最多 1200 像素，透明的地方还是透明的。
    pub png: String,
    /// `png` 的宽、高（像素）。
    pub width: u32,
    pub height: u32,
    /// 整张图在页面上的 `[宽, 高]`（pt），沿图自己的边量。
    pub size_pt: [f32; 2],
    /// 露出来的部分 `[左, 上, 右, 下]`：占整张图宽、高的比例（0–1），左上角是原点，y 向下。没裁过是
    /// `[0, 0, 1, 1]`。
    pub rect: [f32; 4],
}

/// `obj.imageSource` 的参数。只有主进程能发。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ObjImageSourceParams {
    pub doc_id: u32,
    /// 那张图的编号。
    pub id: u64,
}

/// `obj.exportImage` 的参数。只有主进程能发。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ObjExportImageParams {
    pub doc_id: u32,
    /// 那张图的编号。
    pub id: u64,
    /// 写到哪里（完整路径）。不能是正开着的文档。
    pub path: String,
    /// 选位置之前 `obj.imageSource` 说的格式。现在不是这个格式了（图换过）就不写，报 `INVALID_ARGUMENT`。
    pub format: ExportFormat,
}

/// 文件里一张图的原图：像素不缩放，朝向是文件里存的，裁掉、剪掉的部分也在里面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImageSource {
    /// `jpeg` 是文件里的 JPEG 字节原样取出来；别的图重新编码成 PNG，透明的地方透明。
    pub format: ExportFormat,
    /// 原图的宽、高（像素）。
    pub width: u32,
    pub height: u32,
    /// 页面上只露出一部分（裁过、被剪切着）时为真；没有时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cropped: Option<bool>,
}

/// 主进程命令 `export_original` 的参数。用户取消了选位置时命令返回 null。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ExportOriginalParams {
    pub doc_id: u32,
    /// 那张图的编号。
    pub id: u64,
}

/// 主进程命令 `export_original` 的返回值：写好了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OriginalExported {
    /// 命令 `export_original_reveal {exportId}` 用：在资源管理器里选中这个文件。路径只留在主进程里。
    pub export_id: u32,
    /// 写出的文件名，不带路径。
    pub name: String,
    /// 原图的宽、高（像素）。
    pub width: u32,
    pub height: u32,
    /// 同 [`ImageSource::cropped`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cropped: Option<bool>,
}

/// `edit.cropImage` 的参数。裁剪不删图里的像素，以后可以改、可以恢复。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditCropImageParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub id: u64,
    /// 要露出来的部分，写法同 [`ImageCropInfo::rect`]；`null` 是恢复整张图。宽、高都不能小于
    /// [`IMAGE_CROP_MIN_MM`]。
    pub rect: Option<[f32; 4]>,
}

/// `edit.setClip` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditSetClipParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 要剪切（或者去掉剪切）的对象，都要在同一页上。
    pub ids: Vec<u64>,
    /// 当剪切用的路径对象，和 `ids` 在同一页上、不在 `ids` 里：它从页面上拿走，`ids` 只露出它里面的部分。`null` 是
    /// 去掉 `ids` 的剪切。
    pub shape: Option<u64>,
}

/// `edit.replaceImage` 的参数。新图放在原来看得见的那个框里：比例不变、放得下为止、居中；编号、层级、不透明度、
/// 混合模式、转的角度不变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditReplaceImageParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub id: u64,
    /// 只传文件名。
    pub name: String,
    /// PNG、JPEG 的 Base64，限制同 `comp.placeImage`。
    pub data: String,
}

// ---- 组件（《接口协议》6.3）----

/// 勾选框的附加参数。置入或修改时可逐项省略，长度、字号均用 pt。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct CheckboxParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label_side: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
}

/// 组件特有参数（`extra` 里）的一个值。是什么类型、能取哪些值按组件参数定义
///（`engine/magpdf-components/src/params.rs` 里 `extra.` 开头的键）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(untagged)]
#[ts(export)]
pub enum ComponentParamValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

/// 组件现在的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ComponentValues {
    pub content: String,
    /// 字号、框边长、条高或 QR 模块尺寸（pt）。
    pub size: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ec_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkbox: Option<CheckboxParams>,
    /// 这种组件特有的参数（箱号的封号、箱型……），每一项都给出现在的值。没有这种参数的组件省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub extra: Option<std::collections::BTreeMap<String, ComponentParamValue>>,
}

/// [`ObjectSummary::comp`]。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ComponentInfo {
    /// `text`、`date`、`checkbox`、`code128`、`qr`、`textstamp`、`container`、`blno`、`awb`、`amountwords` 或 `serial`。
    #[serde(rename = "type")]
    pub kind: String,
    pub params: ComponentValues,
    /// 文本组件选的字体里缺字、这些字换了别的字体时有这一项（方案 5.2“不静默替换”）。没换时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub substituted: Option<FontSubstitution>,
    /// 有框的文本（`extra.boxWidth` 大于 0）才有：框里的字现在是什么样。没有框时省略。
    #[serde(default, rename = "box", skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text_box: Option<TextBox>,
    /// 设过字段名或者填写顺序的字段才有（套打，方案 10.6）。都没设时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub field: Option<FieldInfo>,
    /// 组件里的内容和生成时对不上（被别的软件改过，方案 11.4）为 true。对得上的、没记校验值的（旧文件里的）省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub modified: Option<bool>,
    /// 组件是更新版本的 MagPDF 做的（《文件私有数据格式规范》第 8 节）为 true，否则省略：能整体移动、删除、复制，
    /// 参数只读（`comp.update` 报 `E_COMP_TOO_NEW`），`params` 是按这一版认得的键读出来的，只供显示；这时不给
    /// `modified`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub too_new: Option<bool>,
}

/// 有框的文本现在排成什么样（[`ComponentInfo::text_box`]）。这时 [`ObjectSummary::bbox`] 是框，不是字的墨迹。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextBox {
    /// 实际用的字号（pt，组件自己的坐标里）：`extra.overflow` 是 `shrink` 时可能比参数里的 `size` 小。
    pub size: f32,
    /// 放不下：缩到最小字号仍超出框，或者 `extra.overflow` 是 `warn` 而超出了框。`none` 时恒为 false。
    pub overflow: bool,
    /// 组件被整体放大到几倍（没有缩放是 1）。转过角度、两个方向缩放不一样时省略，这时不能靠改框宽、框高来改大小。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scale: Option<f32>,
}

/// 字段的名字和填写顺序（[`ComponentInfo::field`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FieldInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// 在这一页上的填写顺序，从 1 数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tab: Option<u32>,
}

/// 组件里有字换了字体：选的字体里没有 `chars` 这些字，它们用 `font` 画的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FontSubstitution {
    /// 换上去的字体的族名（[`SystemFont::family`] 那样给用户看的名字）；用了不止一款时是第一款。
    pub font: String,
    /// 被换的字，不重复，按出现的先后，最多 20 个。
    pub chars: String,
}

/// 置入、修改组件时给的参数。省略的项：置入时用默认值，修改时沿用现在的值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ComponentParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ec_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkbox: Option<CheckboxParams>,
    /// 这种组件特有的参数，可以只给要改的几项。这种组件没有的键报 `INVALID_ARGUMENT`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub extra: Option<std::collections::BTreeMap<String, ComponentParamValue>>,
}

/// `comp.place` 的参数。`at` 只能是点，是组件左上角的位置
///（《接口协议》6.3 里还可以是矩形）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompPlaceParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_id: u32,
    #[serde(rename = "type")]
    pub kind: String,
    pub params: ComponentParams,
    /// `[x, y]`，PDF 用户空间。
    pub at: [f32; 2],
}

/// `comp.placeImage` 的参数。at 为可见页面左上角坐标（y 向下、pt），data 为 PNG/JPEG 的 Base64。
/// name 只传文件名，文档保存图片对象和文件名。
/// `kind` 为 `image`（默认）、`seal` 或 `signature`：印章和签名按正片叠底盖在页面上，
/// 默认宽 40 mm、30 mm，高度按比例，不透明度 0.95。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompPlaceImageParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_id: u32,
    pub at: [f32; 2],
    pub name: String,
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<String>,
}

/// 骑缝章一次最多盖多少页（`comp.placeSeamSeal`）。
pub const SEAM_SEAL_MAX_PAGES: usize = 200;

/// 骑缝章盖在页面的哪一边（按页面显示出来的方向）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SeamEdge {
    #[default]
    Right,
    Left,
}

/// `comp.placeSeamSeal` 的参数：把一枚印章按页数切成竖条，每页一条，贴在页面的边上（《组件参数定义》4.11）。
/// 各页叠放、错开一点时拼成完整的印章。几页一起盖是一条命令，撤销一步。只能添加内容的页也能盖。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct CompPlaceSeamSealParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 要盖的页，2–[`SEAM_SEAL_MAX_PAGES`] 个，不许重复。先后就是分片的先后：盖在右边时第 1 个页拿印章最左边
    /// 的一条，依次往右；盖在左边时第 1 个页拿最右边的一条，依次往左。
    pub page_ids: Vec<u32>,
    /// 印章图片的文件名（只是名字，记在对象上）。
    pub name: String,
    /// PNG / JPEG 的 Base64，限制同 `comp.placeImage`。
    pub data: String,
    /// 省略是右边。
    #[serde(default)]
    pub edge: SeamEdge,
    /// 整枚印章的宽（pt），20–100 mm；高按图片比例。
    pub width: f32,
    /// 印章顶边离页面顶边多远（pt，按页面显示出来的方向）。省略时每一页各自上下居中。
    /// 给了数：不能是负的，印章也不能伸出最矮那一页的底边。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub top: Option<f32>,
}

/// `comp.placeSeamSeal` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompPlaceSeamSealResult {
    pub version: u32,
    /// 各页那一条的对象编号，和 `pageIds` 一一对应。
    pub comp_ids: Vec<u64>,
    /// 这次盖的这一组分片的标识（[`SeamPart::group`]）。
    pub group: String,
}

/// 骑缝章的一条分片（[`ImageInfo::seam`]）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SeamPart {
    /// 同一次盖的各条分片共用的标识（《文件私有数据格式规范》的 `/GID`）。
    pub group: String,
    /// 第几个页的那一条，1 起，按盖的时候 `pageIds` 的先后（和盖在哪一边无关）。
    pub index: u32,
    /// 一共几条。
    pub count: u32,
}

/// 置入图片的信息。dpi 是置入后两个方向中较低的分辨率。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ImageInfo {
    /// `image`、`seal` 或 `signature`。
    pub kind: String,
    pub name: String,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub dpi: f32,
    /// 印章、签名的不透明度（0.3–1）。普通图片没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub opacity: Option<f32>,
    /// 这个对象是骑缝章的一条分片时有（这时 `kind` 是 `seal`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seam: Option<SeamPart>,
}

/// 参数检查的结果（《接口协议》5.3 `Check`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum CheckSeverity {
    Error,
    Warning,
}

/// 一条参数检查结果。`E_COMP_INVALID` 的 `data.checks` 里也是它。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Check {
    pub severity: CheckSeverity,
    /// 出问题的参数名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    pub message: String,
}

/// `comp.place` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompPlaceResult {
    /// 新组件的对象编号。
    pub comp_id: u64,
    pub version: u32,
    /// 原型没有警告，恒为空。
    pub checks: Vec<Check>,
}

/// `comp.update` 的参数：按新参数重新生成，左上角留在原处（给了 `at` 时挪到那里），编号不变。返回 [`EditResult`]。
/// 参数、位置都没变时什么也不做，不产生历史记录；组件被别的软件改过（[`ComponentInfo::modified`]）时例外，照样按参数
/// 重新生成。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompUpdateParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub comp_id: u64,
    pub params: ComponentParams,
    /// 左上角的新位置 `[x, y]`（PDF 用户空间，同 [`CompPlaceParams::at`]）。省略时不动。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub at: Option<[f32; 2]>,
}

/// 字段名最多多少个字。
pub const FIELD_NAME_MAX_CHARS: usize = 40;

/// `comp.setField` 的参数。不是字段的组件（序号、文字章）报 `INVALID_ARGUMENT`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompSetFieldParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub comp_id: u64,
    /// 去掉首尾空白之后最多 [`FIELD_NAME_MAX_CHARS`] 个字，不许有控制字符；空的是去掉名字。
    pub name: String,
}

/// `comp.setTabOrder` 一次最多几个字段。
pub const TAB_ORDER_MAX: usize = 500;

/// `comp.setTabOrder` 的参数：一页一页编号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompSetTabOrderParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_id: u32,
    /// 依次编成 1、2、3……，1–[`TAB_ORDER_MAX`] 个，不许重复，都要是这一页上的字段。这一页上没有列出来的字段
    /// 去掉编号。
    pub comp_ids: Vec<u64>,
}

/// `comp.dissolve` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct CompDissolveParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 里面不是组件的不动；一个组件都没有报 3005。
    pub ids: Vec<u64>,
}

/// `comp.dissolve` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CompDissolveResult {
    pub version: u32,
    /// 解散了几个组件。
    pub dissolved: u32,
    /// 其中拆不开、只去掉组件标记、留成一个内容组的有几个。
    pub kept_whole: u32,
    /// 解散出来的对象（留成内容组的就是那个内容组），从下到上。
    pub ids: Vec<u64>,
}

/// `obj.list` 一次最多返回的条数（《接口协议》5.3）。
pub const OBJ_LIST_MAX: u32 = 2000;

/// `obj.list` 的参数。返回 `ObjectSummary[]`，按层级从下到上。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ObjListParams {
    pub doc_id: u32,
    pub page_id: u32,
    #[serde(default)]
    pub offset: u32,
    /// 省略或超过 [`OBJ_LIST_MAX`] 时按 [`OBJ_LIST_MAX`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// 命中测试的模式（《接口协议》6.4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HitMode {
    /// 最上面一个看得见的对象。
    Top,
    /// 光标下的全部对象，自上而下。
    All,
}

/// `obj.hitTest` 的参数。返回 `ObjectSummary[]`。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ObjHitTestParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// `[x, y]`，PDF 用户空间。
    pub point: [f32; 2],
    pub mode: HitMode,
}

/// `obj.get` 要哪一类详情。原型有 `text`、`style`，没有 `raw`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ObjDetailKind {
    Text,
    Style,
}

/// 混合模式（ISO 32000-1 11.3.5）：对象的颜色和它下面的颜色怎么合起来。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BlendMode {
    /// 正常：直接盖在上面
    #[default]
    Normal,
    /// 正片叠底
    Multiply,
    /// 滤色
    Screen,
    /// 叠加
    Overlay,
    /// 变暗
    Darken,
    /// 变亮
    Lighten,
    /// 颜色减淡
    ColorDodge,
    /// 颜色加深
    ColorBurn,
    /// 强光
    HardLight,
    /// 柔光
    SoftLight,
    /// 差值
    Difference,
    /// 排除
    Exclusion,
    /// 色相
    Hue,
    /// 饱和度
    Saturation,
    /// 颜色
    Color,
    /// 明度
    Luminosity,
}

/// 对象画出来的样子（`obj.get` 的 `detail: "style"`）。颜色给的是看到的 RGB，原来的色彩空间另问 `color.objects`。
/// 线宽、线型、不透明度只有路径有。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct StyleDetail {
    /// 填充色（文字的颜色）；不填充的路径、图像这类对象省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    /// 描边色；不描边时省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Color>,
    /// 页面上看到的线宽（pt，四舍五入到 0.01）；不描边的路径、别的对象省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f32>,
    /// 线型；不描边的路径、别的对象省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<LineDash>,
    /// 路径的不透明度（0–1）；别的对象省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// 混合模式。路径、文字、图像、内容组都有；组件、印章、签名、套打底图不能改，省略；从文件里查不出来时也省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<BlendMode>,
}

/// `obj.get` 的参数（《接口协议》6.4）。返回 `ObjDetail[]`，和 `ids` 一一对应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ObjGetParams {
    pub doc_id: u32,
    pub ids: Vec<u64>,
    pub detail: ObjDetailKind,
}

/// 文字对象的文字（`obj.get` 的 `detail: "text"`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextDetail {
    pub content: String,
    /// 字体名（去掉了子集前缀）
    pub font: String,
    /// 字号（pt）
    pub size: f32,
    pub editable: bool,
    /// 不能改时的原因，可以直接显示
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 一个对象的详情，只有请求的那一类。`text`：不是文字对象（或者是文本组件）时省略。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ObjDetail {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<TextDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<StyleDetail>,
}

// ---- 编辑与撤销（《接口协议》6.5、6.8）----

/// `text.line` 的参数：`id` 是一个文字对象，返回它所在的一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextLineParams {
    pub doc_id: u32,
    pub id: u64,
}

/// 一行里的一个文字对象在整行文字里占的区间。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextLineSegment {
    pub id: u64,
    /// 在 [`TextLineResult::text`] 里的起止位置，按字符（Unicode 码点）数，不是 JavaScript 字符串的下标；
    /// 两个对象之间补出来的空格不属于任何一段。
    pub start: u32,
    pub end: u32,
    /// 这个对象的字体名（去掉了子集前缀）
    pub font: String,
}

/// `text.line` 的返回值：点到的文字对象所在的一行。一行是排版上在同一行、方向相同、字全在这一行里、能一起改的
/// 文字对象（不是组件，看不见的文字不和看得见的混在一起）；遇到不能改的对象（Type3、没有 Unicode 映射）范围缩到点的
/// 对象左右连着的、能改的那些；点的对象自己跨了几行的，只有它自己。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextLineResult {
    /// 这一行里的对象，按阅读顺序
    pub ids: Vec<u64>,
    /// 整行的字。两个对象之间看上去有空格、文件里没有空格字符的地方补一个空格（不属于任何一段）。
    pub text: String,
    /// 整行的包围盒 `[left, bottom, right, top]`（PDF 用户空间），口径同 `obj.list` 的 `bbox`。
    /// PDFium 给不出来时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub bounds: Option<[f32; 4]>,
    pub segments: Vec<TextLineSegment>,
    /// 点的那个对象本身不能改时的原因，可以直接显示
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
}

/// `edit.setText` 改的范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TextScope {
    /// 只改 `id` 这一个对象，`text` 是它的新文字（老行为的范围，不给 `scope` 就是它）。
    #[default]
    Object,
    /// 改整行：`text` 是 `text.line` 读到的那一行的新文字。没碰到的对象前面的一个都不动，后面的只沿基线平移，
    /// 碰到的重新生成。
    Line,
}

/// `edit.setText` 的参数：把文字对象（或者它所在的一行）的文字换掉（方案 5.2 三级回退），原对象编号不变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditSetTextParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub id: u64,
    pub text: String,
    /// 改的范围，不给就是 `object`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<TextScope>,
}

/// `edit.setText` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditSetTextResult {
    pub version: u32,
    /// 用到的最高一级：1 原字体，2 补字形，3 换字体
    pub tier: u8,
    /// 有字换了字体：界面提示“字体已替换”（方案 5.2）
    pub font_replaced: bool,
    /// 主要用的字体：新字用的，没有新字时是第一段用的
    pub font: String,
    /// 改完以后这一行（`scope` 是 `object` 时是这个对象）里的全部对象，按阅读顺序：没动的、平移的、重新生成的、
    /// 新加的。界面改完选中它们。
    pub ids: Vec<u64>,
    /// 换了字体的字（不含空白），不重复，按出现的先后；没有字换字体时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub substituted: Option<String>,
    /// 第一个换了字体的字用的字体（给用户看的名字，像“宋体”）；没有字换字体时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub substitute_font: Option<String>,
}

/// `text.checkText` 的参数，含义和 `edit.setText` 的一样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct TextCheckTextParams {
    pub doc_id: u32,
    pub id: u64,
    pub text: String,
    /// 改的范围，不给就是 `object`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope: Option<TextScope>,
}

/// `text.checkText` 的返回值：照 `edit.setText` 的规矩算出来的，但是什么也没改。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextCheckTextResult {
    /// 会换字体的字（不含空白），不重复，按出现的先后；没有时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub substituted: Option<String>,
    /// 第一个换了字体的字用的字体（给用户看的名字，像“宋体”）；没有字换字体时省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub substitute_font: Option<String>,
    /// 这样改会被拒绝时的原因，可以直接显示；这时上面两项省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
}

/// 选定的一款字体：族名加粗细、斜体。族名是 [`SystemFont::family`] 或它的别名，不分大小写。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct FontChoice {
    pub family: String,
    /// 要粗体。这个族没有粗体的字体文件时报 `E_FONT_UNUSABLE`，不做假粗体。
    #[serde(default)]
    pub bold: bool,
    /// 要斜体。这个族没有斜体的字体文件时报 `E_FONT_UNUSABLE`，不做假斜体。
    #[serde(default)]
    pub italic: bool,
}

/// `edit.setTextFont` 的参数：改一个文字对象的字体、字号，文字内容、位置（基线起点）、颜色不变，编号不变。
/// `font`、`size` 至少给一样，两样都给时算一步。只能改 `obj.get` 说可以改字的文字对象，
/// 不能改的报 `E_TEXT_NOT_EDITABLE`；文本组件的字体在组件参数里，用 `comp.update`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditSetTextFontParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub id: u64,
    /// 换成这款字体，重新嵌入一份只含用到的字的子集。字体不许嵌入报 `E_FONT_NOT_EMBEDDABLE`；
    /// 系统里没有这款字体、没有要的粗细，或者字体里缺这段文字里的字，报 `E_FONT_UNUSABLE`
    ///（`message` 里写清楚是哪一种、缺哪几个字），不悄悄换成别的字体。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<FontChoice>,
    /// 新的字号（pt），和 [`TextDetail::size`] 是同一个量：页面上实际看到的大小，4–200。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
}

/// `edit.setTextFont` 的返回值：改完之后的字体名和字号，和再 `obj.get` 一次读到的一样。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditSetTextFontResult {
    pub version: u32,
    pub font: String,
    pub size: f32,
}

// ---- 字体（《接口协议》6.10）----

/// 系统里的一个字体族（`font.system`）。同一个族的常规、粗体、斜体合成一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SystemFont {
    /// 给用户看的族名：字体里有中文族名的用中文名（“微软雅黑”），没有的用英文名（“Arial”）。
    pub family: String,
    /// 这个族别的叫法（英文族名等，不含 `family` 本身），搜索和按名字找字体时用。
    pub aliases: Vec<String>,
    /// 许可允许嵌入（OS/2 fsType，方案 5.4）。不允许的不能用于新文字，界面上置灰。
    pub embeddable: bool,
    /// 有常用汉字。界面把这些排在前面。
    pub cjk: bool,
    /// 有粗体的字体文件。
    pub bold: bool,
    /// 有斜体的字体文件。
    pub italic: bool,
    /// 随程序带的字体（这一族没有一个文件来自系统）：界面用文件名向主进程要字体文件来显示字样。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub builtin: Option<BuiltinFont>,
}

/// 一款随程序带的字体用哪几个文件（程序旁边 `fonts\` 里的，只有文件名，不带目录）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BuiltinFont {
    /// 常规体的文件名。
    pub regular: String,
    /// 粗体的文件名；没有真的粗体时没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bold: Option<String>,
}

/// `font.system` 的返回值：有汉字的系统字体在前，随程序带的字体在中间，其余系统字体在后，各自按族名排，没有重复的族。
/// 不带参数。字体列表在引擎进程里只扫一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FontSystemResult {
    pub fonts: Vec<SystemFont>,
}

/// `font.document` 的参数：查这几页的页面内容用到了哪些字体（字体面板）。只读，不要 `baseVersion`。
/// 界面一批一批地问完整份文档。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct FontDocumentParams {
    pub doc_id: u32,
    /// 要查的页，1–[`FONT_DOCUMENT_MAX_PAGES`] 个，不许重复。
    pub page_ids: Vec<u32>,
}

/// `font.document` 一次最多查多少页。
pub const FONT_DOCUMENT_MAX_PAGES: usize = 100;

/// 文档里一款字体的状态（`font.document`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum FontState {
    /// 字体嵌在文档里，名字没有子集前缀。
    Embedded,
    /// 字体嵌在文档里，名字带子集前缀（`ABCDEF+`）：只嵌入了用到的字。
    Subset,
    /// 没有嵌入，是 PDF 的 14 款标准字体，阅读器都自带。
    Standard,
    /// 没有嵌入，这台电脑上有这款字体。
    System,
    /// 没有嵌入，这台电脑上也没有：显示用的是替代字体。
    Missing,
}

/// 一页上用到的一款字体（`font.document`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocumentFont {
    /// PDF 里的字体名（BaseFont），去掉子集前缀。没有名字的（Type3 之类）是空字符串。
    pub name: String,
    pub state: FontState,
    /// 名字对上的系统字体族名，和 `font.system` 的 `family` 同一个叫法；对不上就没有。
    /// `state` 是 `system` 时一定有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub family: Option<String>,
    /// 这一页上用这款字体的文字对象个数（Form XObject 里面的也算）。
    pub uses: u32,
}

/// 一页用到的字体（`font.document`）：同一款（`name` 和 `state` 都相同）只出一项，按 `name` 的码点顺序排。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageFonts {
    pub page_id: u32,
    pub fonts: Vec<DocumentFont>,
}

/// `font.document` 的返回值：`pages` 和参数里的 `pageIds` 一一对应、顺序相同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FontDocumentResult {
    /// 查的时候文档的版本号。
    pub version: u32,
    pub pages: Vec<PageFonts>,
}

/// `edit.transform` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditTransformParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub ids: Vec<u64>,
    /// `[a, b, c, d, e, f]`，左乘到对象上。
    pub matrix: [f32; 6],
    /// 剪切路径是否一起变换。原型里还不起作用。
    #[serde(default)]
    pub clip_follows: bool,
}

/// `edit.transformEach` 一次最多几项。
pub const TRANSFORM_ITEMS_MAX: u32 = 5000;

/// `edit.transformEach` 的一项：同一页上的几个对象，左乘同一个矩阵。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct TransformItem {
    pub ids: Vec<u64>,
    /// `[a, b, c, d, e, f]`，左乘到对象上，按对象所在页的 PDF 用户空间。
    pub matrix: [f32; 6],
}

/// `edit.transformEach` 在做什么，历史记录里照它写。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum TransformLabel {
    /// 移动、缩放、旋转、斜切
    #[default]
    Transform,
    /// 对齐
    Align,
    /// 等间距分布
    Distribute,
    /// 翻转
    Flip,
}

/// `edit.transformEach` 的参数。要么全做，要么全不做。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditTransformEachParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 1 到 [`TRANSFORM_ITEMS_MAX`] 项，一个对象只能出现一次。单位矩阵的项跳过。
    pub items: Vec<TransformItem>,
    /// 省略是 [`TransformLabel::Transform`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label: Option<TransformLabel>,
}

/// 颜色所在的色彩空间。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ColorSpace {
    /// DeviceRGB，三个分量
    Rgb,
    /// DeviceCMYK，四个分量，1 是满墨
    Cmyk,
    /// DeviceGray，一个分量，1 是白
    Gray,
    /// 文件里定义的色彩空间：专色、ICC 之类。是哪一个看 [`Color::id`]
    Named,
}

/// 带色彩空间的颜色。`rgb`、`cmyk`、`gray` 的分量在 0–1 之间；`named` 的分量照文件里的写法（专色、ICC 是 0–1，
/// Lab、索引色不是）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct Color {
    pub space: ColorSpace,
    pub components: Vec<f32>,
    /// `named` 必须给，别的不能给：引擎给这份文档里的色彩空间编的号（[`Swatch`] 里带着）。只在这次打开期间、只在
    /// 这份文档里有效
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<u32>,
}

/// 文件里定义的色彩空间是哪一种。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NamedSpaceKind {
    /// 专色（Separation），一个分量，1 是满墨
    Separation,
    /// 几个墨一起（DeviceN、NChannel）
    DeviceN,
    /// 带 ICC 特性文件的灰度、RGB、CMYK，看分量个数
    Icc,
    Lab,
    /// CalGray、CalRGB
    Calibrated,
    /// 索引色，分量是色表里的序号
    Indexed,
}

/// `named` 的色彩空间是什么，给界面起名字、决定能不能改数值用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct NamedSpace {
    pub kind: NamedSpaceKind,
    /// 专色、DeviceN 每个墨的名字，和分量一一对应；别的是空的
    pub colorants: Vec<String>,
}

/// 色板上的一个颜色。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Swatch {
    /// 原来的颜色，可以原样交给 `edit.setStyle`、`edit.insertShape`
    pub color: Color,
    /// 看到的颜色（0–255），引擎渲染用的就是它
    pub rgb: [u8; 3],
    /// `named` 才有
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub named: Option<NamedSpace>,
}

/// `color.document` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ColorDocumentParams {
    pub doc_id: u32,
    pub page_ids: Vec<u32>,
}

/// 色板上的一个颜色，和这一页上有几处用它。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct UsedColor {
    pub swatch: Swatch,
    pub count: u32,
}

/// 一页最多给几个颜色，多的只留用得最多的。
pub const PAGE_COLORS_MAX: u32 = 256;

/// 一页上路径、文字用到的颜色（填充、描边都算，图像、渐变里的不算），用得多的在前，最多 [`PAGE_COLORS_MAX`] 个。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageColors {
    pub page_id: u32,
    pub colors: Vec<UsedColor>,
}

/// `color.objects` 的参数。返回 [`ObjectColors`] 的数组，和 `ids` 一一对应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ColorObjectsParams {
    pub doc_id: u32,
    pub ids: Vec<u64>,
}

/// 一个对象的颜色，连色彩空间。只有路径、文字有；不填充（描边）的、图案颜色的省略。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ObjectColors {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fill: Option<Swatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stroke: Option<Swatch>,
}

/// `color.pick` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ColorPickParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// `[x, y]`，PDF 用户空间，同 `obj.hitTest`
    pub point: [f32; 2],
    /// 现在 1 pt 显示成几个设备像素：取色按这个大小画，和用户看到的那个像素一致
    pub scale: f32,
    /// 界面上隐藏着的对象，当它们不在，见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// 吸到的颜色是哪里来的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PickSource {
    /// 一个对象的填充色（文字的颜色也是它）
    Fill,
    /// 一个对象的描边色
    Stroke,
    /// 对不上哪个对象的颜色（图片、渐变、半透明叠出来的、空白处）：看到的颜色，RGB
    Pixel,
}

/// 吸管吸到的颜色。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PickedColor {
    pub swatch: Swatch,
    pub source: PickSource,
    /// 是哪个对象的；`pixel` 时省略
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub object: Option<u64>,
}

/// `color.show` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ColorShowParams {
    pub doc_id: u32,
    pub color: Color,
}

/// 一个颜色画出来看到的样子（0–255）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ColorShown {
    pub rgb: [u8; 3],
}

/// 线宽的范围（pt，页面上看到的粗细）。
pub const LINE_WIDTH_MIN_PT: f32 = 0.1;
pub const LINE_WIDTH_MAX_PT: f32 = 50.0;

/// 线型。`dashed`、`dotted` 的长短跟着线宽走，改线宽时重新算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum LineDash {
    /// 实线
    Solid,
    /// 虚线：线宽的 4 倍实、2 倍空
    Dashed,
    /// 点线：圆点，线宽的 2 倍一个
    Dotted,
    /// 文件里别的虚线。只读得到，不能写；不改它就原样留着
    Custom,
}

/// 形状工具画的形状。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ShapeKind {
    Rect,
    RoundRect,
    Ellipse,
    Line,
}

/// 新画的形状的样子。填充、描边至少有一样；直线只有描边。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ShapeStyle {
    /// 省略是不填充
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    /// 省略是不描边
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Color>,
    /// 线宽（pt），[`LINE_WIDTH_MIN_PT`]–[`LINE_WIDTH_MAX_PT`]
    pub line_width: f32,
    /// 不能是 `custom`
    pub dash: LineDash,
    /// 不透明度（0–1），填充和描边一起
    pub opacity: f32,
}

/// `edit.insertShape` 的参数。画出来的是普通路径，不是组件。返回 [`CompPlaceResult`]，`compId` 是新对象的编号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditInsertShapeParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_id: u32,
    pub shape: ShapeKind,
    /// 起点，坐标同 `comp.placeImage` 的 `at`：可见页面左上角是原点，y 向下，pt。直线是一头，别的是外框的一个角
    pub from: [f32; 2],
    /// 终点：直线是另一头，别的是外框的对角。在起点的哪一边都行
    pub to: [f32; 2],
    pub style: ShapeStyle,
    /// 圆角半径（pt），只有 `roundRect` 用；比短边的一半大时按一半算
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub radius: Option<f32>,
}

/// `edit.setStyle` 的参数。一次只给一样；带了别的样式字段会被当作参数不合法拒绝，而不是悄悄忽略。
/// 除了 `fill`、`blend_mode` 和印章、签名的 `opacity`，都只对路径有效。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditSetStyleParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub ids: Vec<u64>,
    /// 填充色。只换颜色，对象的不透明度不动。路径照给的色彩空间写；文字、组件只能是 RGB，给的不是时换成看到的颜色。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Color>,
    /// 不透明度。置入的图片印章和签名是 0.3–1；路径是 0–1，填充和描边一起设。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// 描边色。原来不描边的路径，设了就开始描边。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Color>,
    /// 为 true 时去掉填充；没有描边的路径不行（会什么也看不见）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub no_fill: Option<bool>,
    /// 为 true 时去掉描边；没有填充的路径不行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub no_stroke: Option<bool>,
    /// 页面上看到的线宽（pt），[`LINE_WIDTH_MIN_PT`]–[`LINE_WIDTH_MAX_PT`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_width: Option<f32>,
    /// 线型，不能是 `custom`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dash: Option<LineDash>,
    /// 混合模式。路径、文字、图像、内容组能改；组件、印章、签名不能（印章、签名总是正片叠底，条码叠了别的颜色会扫不出来）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blend_mode: Option<BlendMode>,
}

/// 调整层级的方式（《接口协议》6.5 `edit.zOrder`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ZOrderOp {
    /// 上移一层
    Forward,
    /// 下移一层
    Backward,
    /// 置于顶层
    Front,
    /// 置于底层
    Back,
    /// 放到 `index` 这一层（从下往上数，从 0 起）
    Index,
}

/// `edit.zOrder` 的参数。返回 [`EditResult`]；顺序本来就是那样时版本号不变、不推送 `doc.changed`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditZOrderParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub ids: Vec<u64>,
    pub op: ZOrderOp,
    /// `op` 为 `index` 时必须给
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

/// 一个内容组（Form XObject）里最多有多少个对象还让拆开（`edit.explodeForm`）。
pub const FORM_EXPLODE_MAX_OBJECTS: usize = 5000;

/// `edit.explodeForm` 的参数：把一个内容组（Form XObject）拆开，里面的对象按原来的样子、位置、层级变成页面上
/// 单独的对象（原型对《接口协议》6.5 `edit.enterForm` 的做法：PDFium 改不了 Form 里面的东西，原版、修补版都一样）。
/// 同一个 Form 在别处的引用不动。拆开会让页面走样的、组件、OCR 文字层报 `E_FORM_NOT_EXPLODABLE`，文档不变。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditExplodeFormParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 那个 Form 对象的编号。
    pub id: u64,
}

/// `edit.explodeForm` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditExplodeFormResult {
    pub version: u32,
    /// 拆出来的各个对象的编号，从下到上。撤销后这些编号作废、Form 回到原来的编号；重做后还是这些。
    pub ids: Vec<u64>,
}

/// `clipboard.copy` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct ClipboardCopyParams {
    pub doc_id: u32,
    /// 要复制的对象，都要在同一页上。先后随意，按层级复制。
    pub ids: Vec<u64>,
}

/// `clipboard.copy` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClipboardInfo {
    /// 这次复制的标识，粘贴时带上。再复制一次、引擎重启以后就对不上了。
    pub token: String,
    /// 复制了几个对象。
    pub count: u32,
    /// 复制的对象合起来的外框 `[left, bottom, right, top]`（原来那一页的 PDF 用户空间，剪切过的按露出来的部分）。
    pub bounds: [f32; 4],
}

/// `edit.paste` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditPasteParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 粘到哪一页。
    pub page_id: u32,
    /// [`ClipboardInfo::token`]。
    pub token: String,
    /// 外框的中心放在哪里（这一页的 PDF 用户空间）。省略是原位：显示出来离页面左上角的距离和复制时一样。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub at: Option<[f32; 2]>,
}

/// `edit.duplicate` 的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditDuplicateParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 要复制的对象，都要在同一页上。
    pub ids: Vec<u64>,
    /// 新对象比原来的挪开多少 `[dx, dy]`（PDF 用户空间）。
    pub offset: [f32; 2],
}

/// `edit.paste`、`edit.duplicate` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditPasteResult {
    pub version: u32,
    /// 新对象的编号，从下到上。
    pub ids: Vec<u64>,
}

/// 编组、起名字时，名字最长多少个字。
pub const OBJECT_NAME_MAX_CHARS: u32 = 200;

/// `edit.group` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditGroupParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 至少两个，都在同一页上。里面有编组里的对象时，那一组在页上的全部对象都要带上。
    pub ids: Vec<u64>,
}

/// `edit.group` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditGroupResult {
    pub version: u32,
    /// 新编组的 [`GroupInfo::id`]。
    pub group: String,
}

/// `edit.ungroup` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditUngroupParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 去掉这些对象各自最外层的编组。整组都去掉，不用把一组里的对象写全。
    pub ids: Vec<u64>,
}

/// `edit.regroup` 的参数：图层面板里把几行从一组（或最外层）拖到另一组（或最外层）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditRegroupParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 要挪的对象，都在同一页上。`from` 里面的小组整个跟着走，要把那一组在这一页上的对象都带上。
    pub ids: Vec<u64>,
    /// 从哪一组里拿出来（[`GroupInfo::id`]），这些对象都要在里面；`null` 是它们在最外层。
    pub from: Option<String>,
    /// 放进哪一组（可以是组里的小组）；`null` 是放到最外层。不能是跟着走的那些小组。
    pub into: Option<String>,
    /// 放到哪一层，和 `edit.zOrder` 的 `index` 一样：没挪的对象从下往上数，放在第几个的位置。
    pub index: u32,
}

/// 一页上的一个编组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct GroupRef {
    pub page_id: u32,
    /// [`GroupInfo::id`]。
    pub id: String,
}

/// `edit.setMeta` 的参数。`ids`、`group` 正好给一个，`name`、`locked`、`noPrint` 至少给一个。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct EditSetMetaParams {
    pub doc_id: u32,
    pub base_version: u32,
    /// 改这几个对象自己的，都在同一页上。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ids: Option<Vec<u64>>,
    /// 改一个编组的（不动组里对象自己的）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub group: Option<GroupRef>,
    /// 新名字，最长 [`OBJECT_NAME_MAX_CHARS`] 个字，控制字符、首尾空白会去掉；空串是去掉名字。省略是不改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// 锁定还是解锁。省略是不改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub locked: Option<bool>,
    /// 设成不打印（真），还是照常打印（假），见 [`ObjectSummary::no_print`]。只能和 `ids` 一起给；一个编组要给组里全部
    /// 对象的编号。套打底图、OCR 文字层报错。省略是不改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub no_print: Option<bool>,
}

/// `edit.delete` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditDeleteParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub ids: Vec<u64>,
    /// 为真时，`ids` 里是骑缝章分片的，把同一组的其他分片（在别的页上）也一起删掉，还是一条命令。
    /// 省略是假：只删 `ids` 里的。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub with_seam_group: Option<bool>,
}

/// `page.insert` 的参数（《接口协议》6.2）：在第 `at` 页（页序号，0 起，最大是页数）插入，原来的第 `at` 页和后面的
/// 往后挪。应答是 `{version}`，`doc.changed` 带着插过之后的页面列表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageInsertParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub at: u32,
    pub source: PageSource,
}

/// 插入的页从哪里来。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PageSource {
    /// 一页空白页，宽高是 pt（边长 3–14400）：`{"blank": {"width": 595, "height": 842}}`。
    Blank { width: f32, height: f32 },
    /// 别的 PDF 里的页：`{"file": {"path": "D:\\a.pdf", "pages": [0, 2]}}`。`pages` 是那份文件的页序号（0 起），
    /// 按给的先后插入，省略时是全部。路径只有主进程能给（和 `doc.open` 一样）；要密码才能打开的文件插不了。
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pages: Option<Vec<u32>>,
    },
}

/// `page.delete` 的参数（《接口协议》6.2）。删掉的页由撤销记录留着，撤销时放回原处；不能删掉全部页面。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageDeleteParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_ids: Vec<u32>,
}

/// `page.extract` 的参数（《接口协议》6.2）：把这几页按给的先后另存成新文件 `path`（写同目录临时文件再替换）。
/// 不是修改，版本号不变。路径只有主进程能给（和另存为一样）；不能存到正开着的文档上。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageExtractParams {
    pub doc_id: u32,
    pub page_ids: Vec<u32>,
    pub path: String,
    /// 界面上隐藏着的对象（会话内编号，哪一页的都可以给）。文件里照样有它们，只在返回值的 `hidden` 里说
    /// 它们在写出来的每一页里排第几，给打印跳过它们用。对不上的编号（刚删掉、撤销掉）当没有。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
    /// 写出来做什么用：引擎照它查作者给的权限。
    #[serde(default)]
    #[ts(as = "Option<ExtractPurpose>", optional)]
    pub purpose: ExtractPurpose,
}

/// `page.extract` 写出来的页做什么用。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ExtractPurpose {
    /// 提取页面、拆分、导出为图片：要“复制内容”。没给时算这一种。
    #[default]
    Copy,
    /// 打印：要“打印”。
    Print,
}

/// `page.extract` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageExtractResult {
    /// 存到了哪里。
    pub path: String,
    /// 文件名，给用户看。
    pub title: String,
    /// 写出的字节数。
    pub bytes: u64,
    /// 和 `pageIds` 一一对应：写出来的这一页里要跳过的对象的页内序号（0 起，从小到大）。没有给 `hidden`、
    /// 哪一页都没有时是空的。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<Vec<u32>>>", optional)]
    pub hidden: Vec<Vec<u32>>,
}

/// `page.move` 的参数（《接口协议》6.2）。挪过去之后这几页按原来的先后挨着，第一页在第 `to` 页
///（页序号，0 起，最大是页数减去挪的页数）。先后没变时什么也不做（不推送 `doc.changed`，版本号不变）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageMoveParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_ids: Vec<u32>,
    pub to: u32,
}

/// `page.rotate` 的参数（《接口协议》6.2）。只改页面的 `/Rotate`，内容不动；只能叠加内容的页也能转。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageRotateParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_ids: Vec<u32>,
    /// 90 的倍数，正的顺时针。转整圈什么也不做（不推送 `doc.changed`，版本号不变）。
    pub angle: i32,
}

/// `page.deskew` 的参数：几页一起转是一步撤销，有一页做不了就一页也不转。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct PageDeskewParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub pages: Vec<PageDeskew>,
}

/// 一页扫描图要转多少度。绕可见页面的中心转页上的扫描图和看不见的文字，后来放上去的东西不动，页面大小不变。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct PageDeskew {
    pub page_id: u32,
    /// 度，正的顺时针（照显示的样子），-15 到 15，不能是 0。要转正就给 [`OcrPageResult::skew`] 的相反数。
    pub angle: f32,
}

/// `page.setCropBox` 的参数（《接口协议》6.2）。只改页面字典的 `/CropBox`，内容不动；只能叠加内容的页也能裁。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageSetCropBoxParams {
    pub doc_id: u32,
    pub base_version: u32,
    pub page_ids: Vec<u32>,
    /// 新的可见区域 `[left, bottom, right, top]`（PDF 用户空间，未经旋转），和 MediaBox 取交集；角点写反了也行。
    /// `null` 是取消裁剪：可见区域回到整个 MediaBox。和现在一样的页跳过，都一样时什么也不做（不推送
    /// `doc.changed`，版本号不变）。
    pub rect: Option<[f32; 4]>,
}

/// `history.undo`、`history.redo`、`history.list` 的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryParams {
    pub doc_id: u32,
}

/// 历史记录里的一步。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryEntry {
    /// 第几步，从 1 数起（0 是打开时的样子，不列出来）
    pub index: u32,
    /// 可以直接显示的说法，如“移动 2 个对象”
    pub label: String,
    /// 做这一步的时刻，Unix 毫秒
    pub time: u64,
}

/// `history.list` 的返回值：做过的几步在前（从早到晚），撤销了的接在后面；前 `current` 步现在生效。
/// 撤销栈有上限，最早的几步丢掉之后，第 1 步不是打开之后的第一步。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryList {
    pub entries: Vec<HistoryEntry>,
    pub current: u32,
}

/// `history.jump` 的参数：撤销或重做到只有前 `index` 步生效。返回 [`EditResult`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HistoryJumpParams {
    pub doc_id: u32,
    pub index: u32,
}

/// 修改命令、撤销、重做的返回值：新的文档版本号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EditResult {
    pub version: u32,
}

/// `doc.changed` 里一页上的变化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PageChange {
    pub page_id: u32,
    pub added: Vec<u64>,
    pub removed: Vec<u64>,
    pub modified: Vec<u64>,
    /// 这一页画面可能变了的地方 `[left, bottom, right, top]`（PDF 用户空间）：动过的对象改之前和改之后
    /// 包围盒的并集。界面只重画和它相交的瓦片；没有这一项时整页重画。V05 加的，《接口协议》第 7 节还没写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<[f32; 4]>,
}

/// `doc.changed` 事件的参数（《接口协议》第 7 节）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DocChanged {
    pub doc_id: u32,
    pub version: u32,
    pub changes: Vec<PageChange>,
    /// 页面本身有没有变：增删、先后（`page.insert`、`page.delete`、`page.move`）、旋转（`page.rotate`），以及撤销、
    /// 重做它们。
    pub pages_changed: bool,
    /// `pagesChanged` 为真时带上变了之后的页面列表，和不带 `pageIds` 的 `doc.snapshot` 给的一样，按页序。
    /// 界面照它重排页面，不用再问一遍。引擎取不出来时没有这一项，界面自己用 `doc.snapshot` 问。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pages: Option<Vec<PageInfo>>,
}

// ---- 保真校验（《接口协议》6.9）----

/// `fidelity.check` 的参数：马上校验这几页，不等引擎空闲。应答是空的；每一页的结论各发一条
/// `fidelity.result`，已经校验过的页也发。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FidelityCheckParams {
    pub doc_id: u32,
    pub page_ids: Vec<u32>,
}

/// `fidelity.result` 事件的参数（《接口协议》第 7 节）：一页的保真校验有了结论。
/// 三种情况下会发：页面显示之后引擎空闲时校验的；修改命令顺带校验的；`fidelity.check` 要的。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct FidelityResult {
    pub doc_id: u32,
    pub page_id: u32,
    /// `ok` 或 `overlayOnly`，不会是 `pending`。
    pub status: Fidelity,
    /// `overlayOnly` 时的原因。`read_only` 时是写给用户看的一句话，可以直接显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 为 `true` 时这一页连添加内容都不行，同 [`PageInfo::read_only`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read_only: Option<bool>,
}

// ---- 瓦片 ----

/// `render.tiles` 里的瓦片位置：整页像素网格上瓦片左上角。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TileCoord {
    pub x: u32,
    pub y: u32,
}

impl fmt::Display for TileCoord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {})", self.x, self.y)
    }
}

/// 分层渲染里的一层留哪些对象（拖动预览，方案 3.2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum LayerMode {
    /// 底图：去掉指定的对象，其余照常画在白纸上。
    Without,
    /// 对象层：只画指定的对象，别处全透明。像素是**没有预乘**的 BGRA，界面合成时自己预乘。
    Only,
}

/// `render.tiles` 的 `layer`：这一批瓦片只画页面的一层。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TileLayer {
    pub mode: LayerMode,
    /// 对象在会话内的编号，都要在这一页上；有对不上的，这一批瓦片渲染不出来。
    pub object_ids: Vec<u64>,
}

/// `render.tiles` 的参数（《接口协议》6.3）。V06 原型固定 512×512 瓦片。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderTilesParams {
    pub doc_id: u32,
    pub page_id: u32,
    pub scale: f32,
    pub tiles: Vec<TileCoord>,
    pub priority: RenderPriority,
    /// 分层渲染（拖动预览，方案 3.2）：只画页面的一层。省略时画整页。
    ///
    /// 《接口协议》6.3 写的是单独的 `render.layered`，一次返回两张视口大小的位图。原型里位图只有瓦片
    /// 这一条路（共享内存的槽位是 512×512），所以做成 `render.tiles` 的一个参数：两层各发一批瓦片。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<TileLayer>,
}

/// 渲染优先级（《接口协议》6.3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum RenderPriority {
    Visible,
    Prefetch,
    Thumb,
}

/// `render.tiles` 的立即应答。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RenderTilesResult {
    pub request_ids: Vec<u32>,
}

/// `render.tileReady` 事件的参数（《接口协议》第 7 节）：瓦片已写入共享内存。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TileReady {
    pub request_id: u32,
    pub doc_id: u32,
    pub page_id: u32,
    pub scale: f32,
    pub x: u32,
    pub y: u32,
    /// 渲染时的文档版本号。界面据此判断这块瓦片是不是已经过时。
    pub version: u32,
    pub slot: u32,
    pub generation: u32,
}

/// `tile.fetch` 的参数：主进程请引擎确认槽位的代数后从共享内存取像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TileFetchParams {
    pub slot: u32,
    pub generation: u32,
}

/// `tile.fetch` 的返回值。代数对不上时返回错误码 3006（主进程转成 HTTP 410）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TileFetchResult {
    pub slot: u32,
    pub generation: u32,
    pub width: u32,
    pub height: u32,
}

// ---- 主进程发给界面的事件（《接口协议》第 7 节）----

/// `engine.restored` 事件的参数：新引擎已经就绪，这些文档按恢复文件重新打开了。
///
/// 《接口协议》只写了 `docIds`。引擎重启后 `docId` 是重新分配的，界面要靠 `docs` 里的路径才能把
/// 手里的文档和新的 `docId` 对上；对不上的（没能恢复）就当作已经关掉。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EngineRestored {
    pub doc_ids: Vec<u32>,
    pub docs: Vec<DocInfo>,
}

/// `engine.failed` 事件的参数：引擎连续几次都没能重新拉起来，主进程不再重试。
/// 《接口协议》里还没有这个事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct EngineFailed {
    pub message: String,
}

// ---- 批量生成（《接口协议》6.12）----

/// `batch.check` 的参数：总数、起始值、步长都没给时按模板里第一个序号组件的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BatchCheckParams {
    pub doc_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub total: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<u64>,
}

/// 预览的一行：这一张的序号，和每个随序号变的组件写出来的文字（顺序同 `columns`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BatchPreviewRow {
    pub n: u64,
    pub values: Vec<String>,
}

/// 有一张的一个组件检查不通过。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BatchProblem {
    pub n: u64,
    /// 模板的第几页（0 起，按显示的先后）。
    pub page: u32,
    /// 组件叫什么，模板不止一页时带着页号。
    pub component: String,
    /// 哪个参数。
    pub key: String,
    pub message: String,
}

/// `batch.check` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BatchCheckResult {
    /// 用的总数、起始值、步长。
    pub total: u32,
    pub start: u64,
    pub step: u64,
    /// 模板有几页；每一张是这么多页。
    pub pages: u32,
    /// 随序号变的组件（序号组件、内容里写了 `{n}` 或 `{N}` 的组件）；空的说明每一张都一样。
    pub columns: Vec<String>,
    /// 前 3 张和最后一张。
    pub preview: Vec<BatchPreviewRow>,
    /// 检查不通过的，按序号，最多 100 条；`problemCount` 是总条数。
    pub problems: Vec<BatchProblem>,
    pub problem_count: u32,
}

/// `batch.prepare` 的参数（只有主进程能调）：`path` 是任务进程要读的模板写到哪里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPrepareParams {
    pub doc_id: u32,
    pub path: String,
    pub total: u32,
    pub start: u64,
    pub step: u64,
}

/// 页边距（pt），按页面显示的方向（按网格拆分，《货代业务规则》2.5）。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SplitMargins {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

/// `split.detect` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SplitDetectParams {
    pub doc_id: u32,
    pub page_id: u32,
}

/// 按页面上的空白带推断出来的网格。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SplitGuess {
    pub cols: u32,
    pub rows: u32,
    pub margins: SplitMargins,
}

/// `split.detect` 的返回值：`grid` 为 null 时没找到贯穿的空白带，界面退回手动设置。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SplitDetectResult {
    pub grid: Option<SplitGuess>,
}

/// 按网格拆分（《接口协议》6.12 的 `split.grid`）：界面调主进程的命令 `split_grid`，主进程用 `page.extract` 把这几页
/// 写成快照，交给任务进程拆。`labelSize` 是输出的标签宽、高（pt），null 时每页和格子一样大。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SplitGridParams {
    pub doc_id: u32,
    pub page_ids: Vec<u32>,
    pub cols: u32,
    pub rows: u32,
    pub margins: SplitMargins,
    pub label_size: Option<[f32; 2]>,
}

/// 主进程交给任务进程（引擎程序带 `--job` 启动）的活，从标准输入读一行 JSON（方案 3.3）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum JobSpec {
    /// 按序号批量生成：读 `source`（`batch.prepare` 写的），结果写到 `output`。
    #[serde(rename_all = "camelCase")]
    BatchSerial {
        source: String,
        output: String,
        total: u32,
        start: u64,
        step: u64,
    },
    /// 按网格拆分：读 `source`（`page.extract` 写的那几页），结果写到 `output`。
    #[serde(rename_all = "camelCase")]
    SplitGrid {
        source: String,
        output: String,
        cols: u32,
        rows: u32,
        margins: SplitMargins,
        label_size: Option<[f32; 2]>,
    },
    /// 打印：读 `source`（`page.extract` 写的要打的那几页，按打印的先后），逐页送进打印队列。`output` 是打印到
    /// 文件的打印机要写的文件（主进程问好的），别的打印机没有。
    #[serde(rename_all = "camelCase")]
    Print {
        source: String,
        settings: PrintSettings,
        output: Option<String>,
        /// 每一页不打的对象（[`PageExtractResult::hidden`]）；空的就是都打。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hidden: Vec<Vec<u32>>,
        /// 有值时一律作为图像打印，位图最高按这个分辨率渲染（作者只许低质量打印的文档，《接口协议》12.1）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_dpi: Option<u32>,
    },
    /// 导出为图片：读 `source`（`page.extract` 写的那几页），第 i 页写成 `files[i]`。
    #[serde(rename_all = "camelCase")]
    ExportImages {
        source: String,
        /// 和 `source` 的页一一对应的完整路径，扩展名已经带上。
        files: Vec<String>,
        format: ExportFormat,
        dpi: u32,
        quality: u8,
        backdrop: bool,
        /// 每一页不画的对象，同 [`JobSpec::Print`] 的 `hidden`。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        hidden: Vec<Vec<u32>>,
        /// 只画这几个对象（页内序号，从小到大），图的范围是它们外框的并集；这时 `source` 只有一页。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        only: Option<Vec<u32>>,
    },
    /// 优化保存：把 `source`（`doc.writeCopy` 写的）无损地变小，逐页比过画面之后写成 `file`。
    #[serde(rename_all = "camelCase")]
    Optimize { source: String, file: String },
}

/// 任务进程往标准输出写的一行 JSON。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobLine {
    /// 做完了几张。
    Progress { done: u32, total: u32 },
    /// 做完了，结果已经写好；`pages` 是结果的页数。`spool_job` 只有打印任务有：在系统打印队列里的任务编号，主进程
    /// 照它看打印到文件的那一份写完没有。
    #[serde(rename_all = "camelCase")]
    Done {
        pages: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spool_job: Option<u32>,
    },
    /// 优化保存做完了：`bytes` 是写出的字节数，`fallback` 为真是自检没过、写的是没优化的那一份。
    Optimized {
        pages: u32,
        bytes: u64,
        fallback: bool,
    },
    /// 做不成，说明可以直接给用户看。
    Failed { message: String },
}

/// 任务是哪一种。`job.*` 事件里都带着：任务可能在开始的命令返回之前就做完，界面照它说“批量生成”还是“拆分”。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum JobKind {
    BatchSerial,
    SplitGrid,
    Print,
    /// 导出为图片；`job.done` 的 `pages` 是写好了几张图。
    ExportImages,
    /// 优化保存；`job.done` 带着 `optimized`。
    Optimize,
}

/// `job.progress` 事件的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobProgress {
    pub job_id: u32,
    pub kind: JobKind,
    pub done: u32,
    pub total: u32,
}

/// `job.done` 事件的参数。批量生成、拆分的结果已经作为新文档（草稿）打开，`document` 是它；打印没有新文档，
/// `document` 为 null。`pages` 是结果的页数（打印是送进打印队列的页数，几份只算一遍）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobDone {
    pub job_id: u32,
    pub kind: JobKind,
    pub document: Option<DocInfo>,
    pub pages: u32,
    /// 优化保存的结果；别的任务没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub optimized: Option<OptimizeOutcome>,
    /// 打印到文件（Microsoft Print to PDF 这类打印机）时写出来的文件名，不带文件夹；这时文件已经核对过，写完了、不是空的。
    /// 送进真打印机的、别的任务没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<String>,
}

/// 优化保存省了多少（`job.done` 的 `optimized`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OptimizeOutcome {
    /// 原来多少字节：磁盘上那份文件现在的大小；还没存过的草稿是没优化时完整重写的大小。
    pub before: u64,
    /// 存出去的多少字节。
    pub after: u64,
    /// 优化后的画面和原来有不一样，存的是没优化的那一份。
    pub fallback: bool,
}

/// 主进程命令 `optimize_save` 的返回值：任务起来了。位置在这之前由 `choose_optimize_path` 问好。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct OptimizeStarted {
    pub job_id: u32,
    /// 存成的文件名，给用户看。
    pub name: String,
}

/// `job.failed` 事件的参数。`cancelled` 为真时是用户取消的，不用再提示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobFailed {
    pub job_id: u32,
    pub kind: JobKind,
    pub message: String,
    pub cancelled: bool,
}

// ---- 导出为图片（方案 9.1） ----
//
// 和打印一个做法：主进程问好存到哪里，请引擎用 `page.extract` 写快照，任务进程逐页渲染、写文件。

/// 导出成哪种图片。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ExportFormat {
    Png,
    Jpeg,
}

/// 导出的一张图最多多少像素：A4 在 700 dpi 上下，A0 在 200 dpi 上下。
pub const EXPORT_MAX_PIXELS: u32 = 70_000_000;

/// 主进程命令 `export_images` 的参数。用户取消了选位置时命令返回 null。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ExportImagesParams {
    pub doc_id: u32,
    /// 要导出的页，一页一张图。不能重复。
    pub page_ids: Vec<u32>,
    /// 这几页各是文档的第几页（1 起，和 `pageIds` 一一对应）：文件名里用。
    pub page_numbers: Vec<u32>,
    /// 界面上隐藏着的对象，见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
    /// 只导出这几个对象（会话内编号，都要在这一页上，`pageIds` 只能有一页）：图的范围是它们外框的并集，PNG 是
    /// 透明底，JPEG 是白底。省略时导出整页，白底。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub only: Vec<u64>,
    pub format: ExportFormat,
    /// 分辨率，[`RENDER_REGION_DPI_MIN`]–[`RENDER_REGION_DPI_MAX`]。一张图超过 [`EXPORT_MAX_PIXELS`] 时整个任务不做。
    pub dpi: u32,
    /// JPEG 的质量，1–100；PNG 不管它。
    pub quality: u8,
    /// 套打底图画不画。为假时按打印用途画，别的只在屏幕上显示的图层也不画。
    pub backdrop: bool,
}

/// 主进程命令 `export_images` 的返回值：任务起来了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ExportImagesStarted {
    pub job_id: u32,
    /// 要写几张图。
    pub files: u32,
    /// 给用户看的名字：一张图是文件名，几张图是文件夹的名字。
    pub name: String,
}

// ---- 打印（方案 9.4、11.7，《交互设计》6.3） ----
//
// 打印机是 Windows 的事，由主进程问（命令 `printers_list`、`printer_capabilities`、`printer_properties`）；预览要
// 渲染页面，主进程查好纸张和可打印区域后转给引擎（`print.preview`）；打印在任务进程里做（主进程命令
// `print_start`，[`JobSpec::Print`]）。长度的单位除了写明 mm 的都是 pt。

/// 打印机现在的状态（对话框里显示“就绪”“脱机”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PrinterStatus {
    Ready,
    Offline,
    Paused,
    Error,
}

/// 系统里装的一台打印机（主进程命令 `printers_list` 返回 `PrinterInfo[]`，默认打印机排在最前）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterInfo {
    /// Windows 的打印机名，也是 settings.json 里 `printers` 的键。
    pub name: String,
    pub driver: String,
    pub is_default: bool,
    pub status: PrinterStatus,
    /// 打印到文件的打印机（Microsoft Print to PDF、端口是 `FILE:` 的）：开始打印时主进程先问存到哪里。
    pub to_file: bool,
}

/// 打印机支持的一种纸张。宽高是纵向放时的尺寸。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterPaper {
    /// 驱动给的纸张编号（`DMPAPER_*`，或者驱动自己定义的）。
    pub id: i32,
    pub name: String,
    pub width: f32,
    pub height: f32,
}

/// 这台打印机上次用的设置（settings.json 的 `printers[名字]`，《文件私有数据格式规范》9.6）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterMemory {
    /// 打印偏移 X、Y（mm，向右、向下为正）。
    pub offset_mm: Option<[f32; 2]>,
    /// 上次的纸张（名字）。
    pub paper: Option<String>,
}

/// 主进程命令 `printer_capabilities` 的参数：`devmode` 是驱动设置（没有时按驱动的默认值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterCapabilitiesParams {
    pub printer: String,
    pub devmode: Option<String>,
}

/// 主进程命令 `printer_capabilities` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterCapabilities {
    pub papers: Vec<PrinterPaper>,
    /// 驱动设置里现在选的纸张；不在 `papers` 里（驱动的自定义尺寸）时是 null。
    pub paper_id: Option<i32>,
    /// 横向、纵向每英寸的点数。
    pub dpi: [u32; 2],
    pub duplex: bool,
    pub color: bool,
    pub collate: bool,
    pub max_copies: u32,
    /// 看上去是热敏标签打印机（分辨率 203 dpi，或者驱动名是常见的标签打印机）：对话框默认按标签模式打印。
    pub label: bool,
    /// 驱动设置（`DEVMODE`，Base64）：原样带在 [`PrintSettings::devmode`] 里交回来。
    pub devmode: String,
    /// 这台打印机上次用的设置。
    pub remembered: PrinterMemory,
}

/// 缩放（方案 9.4）：实际大小、适合纸张（放大或缩小到正好放进可打印区域）、缩小过大的页面（放得下就不动）、
/// 自定义比例。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "mode")]
#[ts(export)]
pub enum PrintScale {
    Actual,
    Fit,
    Shrink,
    /// `percent`：1–1000。
    Custom {
        percent: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PrintDuplex {
    None,
    /// 长边翻转。
    Long,
    /// 短边翻转。
    Short,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PrintColor {
    Color,
    Gray,
}

/// 打印文档的哪些内容（方案 9.4 的“批注和表单”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum PrintAnnotations {
    /// 文档、批注和表单域，默认
    DocAndAnnots,
    /// 不打印批注和表单域
    DocOnly,
    /// 只打印填在表单域里的内容：用打好的空白表格打印时用，页面本身和别的批注都不打
    FormsOnly,
}

/// 打印设置（打印对话框里选的）。预览和打印用同一份，两边排出来的版一样。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintSettings {
    pub printer: String,
    /// 驱动设置（[`PrinterCapabilities::devmode`]，或者“属性”对话框改过的）；null 时按驱动的默认值。
    pub devmode: Option<String>,
    /// 纸张编号（[`PrinterPaper::id`]）；null 时按驱动设置里的纸张。
    pub paper_id: Option<i32>,
    /// 份数，1–999。
    pub copies: u32,
    /// 逐份打印。
    pub collate: bool,
    pub scale: PrintScale,
    pub duplex: PrintDuplex,
    pub color: PrintColor,
    pub annotations: PrintAnnotations,
    /// 打印偏移 X、Y（mm，向右、向下为正），只在打印时生效。
    pub offset_mm: [f32; 2],
    /// 作为图像打印：每页先渲染成位图再交给打印机（个别驱动矢量输出不对时用）。
    pub as_image: bool,
    /// 标签模式（方案 11.7）：按打印机的分辨率渲染成位图，不做边缘平滑，条和打印点对齐。
    pub label: bool,
}

/// 主进程命令 `printer_properties` 的参数：弹驱动自己的设置对话框。返回改过的驱动设置（Base64），用户取消时
/// 是 null。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterPropertiesParams {
    pub printer: String,
    pub devmode: Option<String>,
}

/// 主进程命令 `print_preview` 的参数：`width` 是预览图（整张纸）的像素宽度。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintPreviewParams {
    pub doc_id: u32,
    pub page_id: u32,
    pub settings: PrintSettings,
    pub width: u32,
    /// 界面上隐藏着的对象（会话内编号，哪一页的都可以给）：预览、条码检查、打印都当它们不在。对不上的编号当没有。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// 引擎方法 `print.preview` 的参数（只有主进程能调）：主进程已经向打印机问好了纸张和可打印区域。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintLayoutPreviewParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// 纸张的宽、高（已经按驱动设置的方向）。
    pub paper: [f32; 2],
    /// 可打印区域：左、上、右、下（纸张左上角为原点，y 向下）。
    pub printable: [f32; 4],
    /// 打印机横向、纵向每英寸的点数（标签模式按它渲染）。
    pub dpi: [u32; 2],
    pub scale: PrintScale,
    pub color: PrintColor,
    pub annotations: PrintAnnotations,
    pub offset_mm: [f32; 2],
    pub label: bool,
    pub width: u32,
    /// 见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// `print_preview`（和 `print.preview`）的返回值。矩形都是左、上、右、下，纸张左上角为原点，y 向下。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintPreview {
    /// 整张纸的预览图：PNG，Base64。页面按设置排在纸上，纸张别处是白的。
    pub png: String,
    /// 纸张的宽、高（已经按方向）。
    pub paper: [f32; 2],
    /// 可打印区域。
    pub printable: [f32; 4],
    /// 页面落在纸上的位置（可以超出纸张）。
    pub placement: [f32; 4],
    /// 页面为了顺着纸张的方向转了 90°。
    pub rotated: bool,
    /// 实际的缩放倍数（1 是实际大小）。
    pub scale: f32,
    /// 页面上有内容落在可打印区域外面，打不出来。看渲染出来的像素：页面的矩形伸出可打印区域、伸出去的只是
    /// 空白页边时不算（物理打印机的可打印区域总比纸小，按矩形算的话 A4 打到 A4 纸上总是“被裁掉”）。
    pub clipped: bool,
    /// 页面的尺寸和纸张不一样（差 1 mm 以上）。
    pub size_mismatch: bool,
    /// 整页都打出来最大能用的缩放倍数（提示“需要缩小到 98%”用）。
    pub fit_scale: f32,
}

/// 主进程命令 `print_start` 的参数：`pageIds` 是要打的页，按打印的先后（范围由界面换算好）。返回任务编号；
/// 打印到文件的打印机用户取消了存到哪里时返回 null。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintStartParams {
    pub doc_id: u32,
    pub page_ids: Vec<u32>,
    pub settings: PrintSettings,
    /// 见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

// ---- 打印校准（方案 10.6，《交互设计》6.4）----

/// 主进程命令 `print_calibrate` 的参数：打一张校准页。用 `settings` 里的打印机、驱动设置、纸张、颜色、标签模式和
/// 偏移；缩放、份数、逐份、双面、批注、作为图像打印不管，一律实际大小、一份、单面、没有批注。返回任务编号，同
/// `print_start`。纸张的宽或高不到 [`CALIBRATION_MIN_PAPER_MM`] 时报 `INVALID_ARGUMENT`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintCalibrateParams {
    pub settings: PrintSettings,
}

/// 校准页的十字线离纸边多远（mm）：左上角的离左边、上边，右下角的离右边、下边。
pub const CALIBRATION_CROSS_MM: u32 = 20;

/// 能打校准页的最小纸张宽、高（mm）。
pub const CALIBRATION_MIN_PAPER_MM: u32 = 60;

/// 主进程命令 `printer_remember_offset` 的参数：记住这台打印机的打印偏移（不动记着的纸张）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrinterOffsetParams {
    pub printer: String,
    /// X、Y（mm，向右、向下为正），各在 ±100 之内。
    pub offset_mm: [f32; 2],
}

/// 引擎方法 `print.calibration` 的参数（只有主进程能调）：按纸张的大小做一页校准页，写到 `path`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintLayoutCalibrationParams {
    pub path: String,
    /// 纸张的宽、高（pt，已经按驱动设置的方向）。
    pub paper: [f32; 2],
    /// 印在页面中间的几项：打印机名、纸张名（驱动没给时是 null）、打这一页时的偏移（mm）。
    pub printer: String,
    pub paper_name: Option<String>,
    pub offset_mm: [f32; 2],
}

// ---- 打印前条码检查（方案 11.5，《交互设计》6.3、6.6）----
//
// 一页一页查：界面调主进程命令 `print_check`，主进程向打印机问好纸张、可打印区域和分辨率，转给引擎
// （`print.check`）。引擎把这一页按打印出来的样子渲染成位图，用 ZXing-C++ 找条码、解码。矩形和预览
// （[`PrintPreview`]）是同一个坐标系：左、上、右、下，纸张左上角为原点，y 向下，单位 pt。

/// 条码的码制。ZXing-C++ 认得、这里没列的归 `other`。GS1-128 是 `code128`（内容以 FNC1 开头），
/// GS1 DataBar 各种变体都是 `dataBar`，ITF-14 是 `itf`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum BarcodeSymbology {
    Code128,
    Code39,
    Code93,
    Codabar,
    Ean13,
    Ean8,
    UpcA,
    UpcE,
    Itf,
    DataBar,
    QrCode,
    MicroQrCode,
    DataMatrix,
    Pdf417,
    Aztec,
    MaxiCode,
    Other,
}

/// 一个条码的一处问题。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum BarcodeProblem {
    /// 原页面上读得出，按打印出来的样子（打印机的分辨率、缩放之后）读不出来。
    Unreadable,
    /// 有一部分落在可打印区域外面，打不全。
    Cut,
    /// 模块宽度（最窄的条、最小的格子，打在纸上的尺寸）低于建议值。
    #[serde(rename_all = "camelCase")]
    SmallModule {
        /// 量出来的（mm）。
        module_mm: f32,
        /// 这种码制建议的最小值（mm）。
        recommended_mm: f32,
    },
}

/// 页面上找到的一个条码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CheckedBarcode {
    pub symbology: BarcodeSymbology,
    /// 内容（文本）。最多 200 个字符，长的截断，末尾加“…”。
    pub text: String,
    /// 条码在纸上的外接矩形（可以有一部分在纸外面）。
    pub rect: [f32; 4],
    /// 量出来的模块宽度（mm，打在纸上的尺寸）；量不出来时是 null。
    pub module_mm: Option<f32>,
    /// 有什么问题；空的就是没有问题。
    pub problems: Vec<BarcodeProblem>,
}

/// 主进程命令 `print_check` 的参数。`settings` 是 null 时还没有选打印机（按网格拆分之后的检查）：纸张就是
/// 页面本身、实际大小，按 203 dpi 的标签打印机算。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintCheckParams {
    pub doc_id: u32,
    pub page_id: u32,
    pub settings: Option<PrintSettings>,
    /// 见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// 一页怎么排在纸上（[`PrintLayoutCheckParams::sheet`]）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintSheet {
    /// 纸张的宽、高（已经按驱动设置的方向）。
    pub paper: [f32; 2],
    /// 可打印区域：左、上、右、下。
    pub printable: [f32; 4],
    pub scale: PrintScale,
    pub offset_mm: [f32; 2],
}

/// 引擎方法 `print.check` 的参数（只有主进程能调）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintLayoutCheckParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// 纸张和排版；null 时纸张就是页面本身，实际大小，没有偏移，整张都能打。
    pub sheet: Option<PrintSheet>,
    /// 打印机横向、纵向每英寸的点数。
    pub dpi: [u32; 2],
    pub annotations: PrintAnnotations,
    /// 标签模式：和打印一样不做边缘平滑。
    pub label: bool,
    /// 见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// `print_check`（和 `print.check`）的返回值：这一页上的条码，从上到下、从左到右。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct PrintCheck {
    pub barcodes: Vec<CheckedBarcode>,
    /// 纸张的宽、高（`rect` 的坐标系）。
    pub paper: [f32; 2],
    /// 页面落在纸上的位置（和 [`PrintPreview::placement`] 一样）。
    pub placement: [f32; 4],
}

// ---- 选中条码的检查结果、原有编号的检查（方案 11.3–11.5）----

/// `barcode.read` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct BarcodeReadParams {
    pub doc_id: u32,
    pub id: u64,
    /// 见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// 页面上一个条码的一处问题（`barcode.read`）。打印前的检查按打印机算，另有 [`BarcodeProblem`]。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", tag = "kind")]
#[ts(export)]
pub enum BarcodeReadProblem {
    /// 读不出来（组件才有：别的对象读不出来就当里面没有条码）。
    Unreadable,
    /// 读出来的和组件的参数不一样（组件才有）。
    Mismatch,
    /// 模块宽度低于建议值，同 [`BarcodeProblem::SmallModule`]。
    #[serde(rename_all = "camelCase")]
    SmallModule { module_mm: f32, recommended_mm: f32 },
    /// 四周的留白被别的东西压住（组件才有）。
    QuietZone,
    /// 只看红光时读不出来：红光扫描枪扫不了这种颜色。
    Color,
}

/// `barcode.read` 读出来的一个条码。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ReadBarcode {
    pub symbology: BarcodeSymbology,
    /// 完整的内容，不截断。
    pub text: String,
    /// 不是条码组件时，这个条码的问题；组件的在 [`BarcodeRead::checks`] 里。
    pub problems: Vec<BarcodeReadProblem>,
}

/// `barcode.read` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BarcodeRead {
    /// 读的时候文档的版本。
    pub version: u32,
    /// 从上到下、从左到右。
    pub barcodes: Vec<ReadBarcode>,
    /// 对象是条码组件时才有：检查出来的问题，空的就是全过。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub checks: Option<Vec<BarcodeReadProblem>>,
}

/// `text.checkNumbers` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(export)]
pub struct TextCheckNumbersParams {
    pub doc_id: u32,
    pub page_id: u32,
    /// 见 [`PrintPreviewParams::hidden`]。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u64>>", optional)]
    pub hidden: Vec<u64>,
}

/// 带校验位的编号是哪一种。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum NumberKind {
    /// 集装箱箱号（ISO 6346）。
    Container,
    /// 空运单号。
    Awb,
}

/// 页面上一个校验位不对的编号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WrongNumber {
    pub kind: NumberKind,
    /// 页面上的写法。
    pub text: String,
    /// 只改校验位的正确写法，空格、横线照原样。
    pub corrected: String,
    /// 以可见页面左上角为原点的四点框（pt，y 向下）：文字的左上、右上、右下、左下。
    pub quad: [[f32; 2]; 4],
}

/// `text.checkNumbers` 的返回值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WrongNumbers {
    /// 读的时候文档的版本。
    pub version: u32,
    /// 从上到下。
    pub numbers: Vec<WrongNumber>,
}

// ---- 诊断与关于（方案 13.4，《接口协议》12 节的主进程命令）----

/// “关于 MagPDF”要显示的内容（主进程命令 `about_info`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AboutInfo {
    /// 软件名。
    pub name: String,
    /// 软件版本。
    pub version: String,
    /// PDFium 的版本（引擎报的）；引擎一次也没有启动成功时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pdfium: Option<String>,
    /// ONNX Runtime 的版本；程序旁边没有识别模型（开发版）时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub onnx_runtime: Option<String>,
    /// 公司、版权（先和 `tauri.conf.json` 里的一样）。
    pub copyright: String,
}

/// 诊断包里会放的一项（主进程命令 `diagnostics_preview`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiagnosticsItem {
    /// 名字，如“运行日志”“崩溃转储”。
    pub name: String,
    /// 一句话说明，如“3 个文件”“没有”。
    pub detail: String,
    /// 压缩前的字节数。
    pub bytes: u64,
}

/// 当前文档能不能附进诊断包。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiagnosticsDocument {
    /// 能附：磁盘上有这份文档（存过盘）。
    pub attachable: bool,
    /// 不能附的原因，直接给用户看。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub reason: Option<String>,
    /// 磁盘上那一份的字节数；不能附时是 0。
    pub bytes: u64,
}

/// 导出诊断包之前给用户看的清单（主进程命令 `diagnostics_preview`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiagnosticsPreview {
    /// 一定会放进去的东西。
    pub items: Vec<DiagnosticsItem>,
    /// 问的是哪份文档就是它的情况；没有当前文档时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub document: Option<DiagnosticsDocument>,
}

/// 导出诊断包的结果（主进程命令 `diagnostics_export`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DiagnosticsExportResult {
    /// 写出来了；用户在保存对话框里取消时是 `false`。
    pub saved: bool,
    /// 写出的 zip 的字节数。
    pub bytes: u64,
}

// ---- 基准 ----

/// `bench.echo` 的参数：原样返回，不碰 PDFium。
pub type EchoParams = PingParams;
/// `bench.echo` 的返回值。
pub type EchoResult = PingParams;

/// `bench.stall` 的参数：通信循环卡住多少毫秒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct StallParams {
    pub ms: u32,
}

/// `bench.roundtrip` 的参数：主进程连续发 `count` 次 `bench.echo`，测量主进程到引擎的往返。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoundtripParams {
    pub count: u32,
}

/// `bench.roundtrip` 的返回值，耗时单位为微秒。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoundtripResult {
    pub durations_us: Vec<f64>,
}

/// `bench.engine` 的参数：让引擎在内部做同口径测量（共享内存读写、JSON 编解码占比、I2 槽位数）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BenchEngineParams {
    /// 每次运行重复的次数。
    pub runs: u32,
    /// 每组测量的迭代次数。
    pub iterations: u32,
}

/// 一项耗时的统计：样本单位为微秒。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Stats {
    pub samples: u32,
    pub median_us: f64,
    pub p95_us: f64,
    pub min_us: f64,
    pub max_us: f64,
}

impl Stats {
    /// 根据一组微秒样本算统计量；空样本返回全 0。P95 用最近秩法（落在 95% 处的样本）。
    pub fn from_samples(mut samples: Vec<f64>) -> Self {
        if samples.is_empty() {
            return Self {
                samples: 0,
                median_us: 0.0,
                p95_us: 0.0,
                min_us: 0.0,
                max_us: 0.0,
            };
        }
        samples.sort_by(|a, b| a.total_cmp(b));
        let n = samples.len();
        let at = |q: f64| -> f64 {
            let idx = ((q * n as f64).ceil() as usize).clamp(1, n) - 1;
            samples.get(idx).copied().unwrap_or(0.0)
        };
        Self {
            samples: u32::try_from(n).unwrap_or(u32::MAX),
            median_us: at(0.5),
            p95_us: at(0.95),
            min_us: samples.first().copied().unwrap_or(0.0),
            max_us: samples.last().copied().unwrap_or(0.0),
        }
    }
}

/// `bench.engine` 的一轮结果。每一项都是"每轮 `iterations` 次测量的统计"。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BenchEngineResult {
    /// 引擎处理一条小消息的编解码合计：请求的 JSON 编码与解码、响应的编码与解码，不含管道读写。
    pub engine_roundtrip: Stats,
    /// 从共享内存读出 512×512 瓦片（`copy_from_slice`）。
    pub shm_read: Stats,
    /// 把一块瓦片写进共享内存槽位（含代数递增）。
    pub shm_write: Stats,
    /// 一块 512×512 瓦片的渲染（PDFium，不写入共享内存）。
    pub render_tile: Stats,
    /// 渲染 + 写入共享内存的合计。
    pub render_and_write: Stats,
    /// 一侧的 JSON 编码耗时。
    pub json_encode: Stats,
    /// 一侧的 JSON 解码耗时。
    pub json_decode: Stats,
    /// 一侧的 MessagePack 编码耗时（只作对照）。
    pub msgpack_encode: Stats,
    /// 一侧的 MessagePack 解码耗时（只作对照）。
    pub msgpack_decode: Stats,
    /// 请求与响应两种消息的 JSON 字节数与 MessagePack 字节数。
    pub json_bytes: u32,
    pub msgpack_bytes: u32,
    /// 引擎能拿到的物理内存（MB），用于 I2 建议。
    pub total_memory_mb: u64,
    /// 系统 CPU 占用（%，采样期间的平均值），说明测量是否受其他任务干扰。
    pub cpu_percent: f64,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fmt::Write as _;
    use std::path::PathBuf;

    use super::*;

    /// ts-rs 导出类型的目录：`TS_RS_EXPORT_DIR`（仓库里由 `.cargo/config.toml` 指到
    /// `packages/protocol/src/generated`），没设时是 crate 下的 `bindings/`。
    fn export_dir() -> PathBuf {
        std::env::var_os("TS_RS_EXPORT_DIR")
            .map_or_else(|| PathBuf::from("bindings"), PathBuf::from)
    }

    /// `constants.ts` 的内容：协议版本、方法名、事件名、错误码，以及界面要用到的几个数值上限。
    fn constants_ts() -> String {
        let mut out = String::from(
            "// 本文件由 magpdf-ipc 的测试 export_protocol_constants 生成（cargo test -p magpdf-ipc），不要手工修改。\n\n",
        );
        out.push_str("/** 协议版本：不兼容修改时加 1（《接口协议》第 4 节）。 */\n");
        writeln!(
            out,
            "export const PROTOCOL_VERSION = {PROTOCOL_VERSION} as const;\n"
        )
        .unwrap();
        out.push_str("/** 方法名（《接口协议》第 4、6 节，以及 V06 原型的测量方法）。 */\n");
        out.push_str("export const METHOD = {\n");
        for (name, value) in method::ALL {
            writeln!(out, "  {name}: '{value}',").unwrap();
        }
        out.push_str("} as const;\n\n");
        out.push_str("/** 事件名（《接口协议》第 7 节）。 */\n");
        out.push_str("export const EVENT = {\n");
        for (name, value) in event::ALL {
            writeln!(out, "  {name}: '{value}',").unwrap();
        }
        out.push_str("} as const;\n\n");
        out.push_str("/** 错误码（《接口协议》第 8 节）。 */\n");
        out.push_str("export const ERROR_CODE = {\n");
        for code in ErrorCode::ALL {
            writeln!(out, "  {}: {},", code.name(), code.code()).unwrap();
        }
        out.push_str("} as const;\n\n");
        out.push_str(
            "/** `obj.list` 一次最多返回的条数；对象更多的页面用 `offset` 分几次取（《接口协议》5.3）。 */\n",
        );
        writeln!(out, "export const OBJ_LIST_MAX = {OBJ_LIST_MAX} as const;").unwrap();
        writeln!(
            out,
            "export const SEAM_SEAL_MAX_PAGES = {SEAM_SEAL_MAX_PAGES} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const FIELD_NAME_MAX_CHARS = {FIELD_NAME_MAX_CHARS} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const OBJECT_NAME_MAX_CHARS = {OBJECT_NAME_MAX_CHARS} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const TRANSFORM_ITEMS_MAX = {TRANSFORM_ITEMS_MAX} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const IMAGE_CROP_MIN_MM = {IMAGE_CROP_MIN_MM} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const LINE_WIDTH_MIN_PT = {LINE_WIDTH_MIN_PT} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const LINE_WIDTH_MAX_PT = {LINE_WIDTH_MAX_PT} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const TAB_ORDER_MAX = {TAB_ORDER_MAX} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const EXPORT_MAX_PIXELS = {EXPORT_MAX_PIXELS} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const CALIBRATION_CROSS_MM = {CALIBRATION_CROSS_MM} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const CALIBRATION_MIN_PAPER_MM = {CALIBRATION_MIN_PAPER_MM} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const FORM_EXPLODE_MAX_OBJECTS = {FORM_EXPLODE_MAX_OBJECTS} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "/** `render.region` 的分辨率范围（每英寸像素）和像素上限。 */"
        )
        .unwrap();
        writeln!(
            out,
            "export const RENDER_REGION_DPI_MIN = {RENDER_REGION_DPI_MIN} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const RENDER_REGION_DPI_MAX = {RENDER_REGION_DPI_MAX} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const RENDER_REGION_MAX_PIXELS = {RENDER_REGION_MAX_PIXELS} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const FONT_DOCUMENT_MAX_PAGES = {FONT_DOCUMENT_MAX_PAGES} as const;"
        )
        .unwrap();
        writeln!(
            out,
            "export const MAX_IMAGE_FILE_BYTES = {MAX_IMAGE_FILE_BYTES} as const;"
        )
        .unwrap();
        out
    }

    #[test]
    fn debug_output_of_unlock_never_shows_the_password() {
        let params = DocUnlockParams {
            doc_id: 7,
            owner_password: "提单 secret 123".to_owned(),
        };
        assert_eq!(format!("{params:?}"), "DocUnlockParams { doc_id: 7, .. }");
    }

    #[test]
    fn a_denied_operation_says_why_and_which_permission_it_needs() {
        use PermissionNeed::{Assemble, Copy, Modify, Print};
        for (need, name, reason) in [
            (Modify, "modify", "作者不允许修改这份文档"),
            (Assemble, "assemble", "作者不允许修改这份文档"),
            (Copy, "copy", "作者不允许复制这份文档的内容"),
            (Print, "print", "作者不允许打印这份文档"),
        ] {
            let error = need.denied();
            assert_eq!(
                serde_json::to_value(&error).unwrap(),
                serde_json::json!({ "code": 2006, "message": reason, "data": { "need": name } })
            );
        }
    }

    #[test]
    fn each_permission_is_checked_on_its_own_and_low_quality_still_prints() {
        use PermissionNeed::{Assemble, Copy, Modify, Print};
        assert_eq!(
            DocPermissions::ALL.require(&[Modify, Assemble, Copy, Print]),
            Ok(())
        );
        for (without, denied) in [
            (
                DocPermissions {
                    modify: false,
                    ..DocPermissions::ALL
                },
                Modify,
            ),
            (
                DocPermissions {
                    assemble: false,
                    ..DocPermissions::ALL
                },
                Assemble,
            ),
            (
                DocPermissions {
                    copy: false,
                    ..DocPermissions::ALL
                },
                Copy,
            ),
            (
                DocPermissions {
                    print: PrintPermission::None,
                    ..DocPermissions::ALL
                },
                Print,
            ),
        ] {
            for need in [Modify, Assemble, Copy, Print] {
                assert_eq!(without.allows(need), need != denied, "{without:?} {need:?}");
            }
            assert_eq!(
                without.require(&[Modify, Assemble, Copy, Print]),
                Err(denied.denied())
            );
        }
        let low = DocPermissions {
            print: PrintPermission::Low,
            ..DocPermissions::ALL
        };
        assert!(low.allows(Print), "只许低质量打印也能打");
    }

    #[test]
    fn names_and_error_codes_are_unique() {
        for table in [method::ALL, event::ALL] {
            let values: BTreeSet<_> = table.iter().map(|(_, value)| *value).collect();
            assert_eq!(values.len(), table.len(), "协议名字不能重复：{table:?}");
        }
        let codes: Vec<i32> = ErrorCode::ALL.iter().map(|c| c.code()).collect();
        assert!(codes.is_sorted(), "错误码按数值从小到大列出：{codes:?}");
        let names: BTreeSet<_> = ErrorCode::ALL.iter().map(|c| c.name()).collect();
        assert_eq!(names.len(), ErrorCode::ALL.len());
        assert!(names.iter().all(|n| n.starts_with("E_")));
    }

    /// `doc.createBlank` 老的调用没有 `pages`：还是一页；给了就按给的。
    #[test]
    fn create_blank_params_default_to_one_page() {
        let old: DocCreateBlankParams = serde_json::from_value(serde_json::json!({
            "path": "a.pdf", "width": 283.5, "height": 425.2,
        }))
        .unwrap();
        assert_eq!(old.pages, 1);
        let three: DocCreateBlankParams = serde_json::from_value(serde_json::json!({
            "path": "a.pdf", "width": 283.5, "height": 425.2, "pages": 3,
        }))
        .unwrap();
        assert_eq!(three.pages, 3);
    }

    /// 和 ts-rs 的导出测试做法一样：`cargo test` 时把协议常量写进导出目录，与生成的类型放在一起。
    #[test]
    fn export_protocol_constants() {
        let dir = export_dir();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("constants.ts"), constants_ts()).unwrap();
    }

    /// `packages/protocol/src/messages.ts` 手工列出要再导出的类型；生成目录里多了类型而它没跟上时在这里报错。
    #[test]
    fn protocol_package_reexports_every_generated_type() {
        let dir = export_dir();
        let Ok(barrel) = std::fs::read_to_string(dir.join("../messages.ts")) else {
            // 导出目录不在协议包里（没有设 TS_RS_EXPORT_DIR）时没有可核对的文件。
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            // constants.ts 和 componentDefs.ts（magpdf-components 生成）是值，由 index.ts 另外导出
            if path.extension().is_none_or(|ext| ext != "ts")
                || stem == "constants"
                || stem == "componentDefs"
            {
                continue;
            }
            assert!(
                barrel.contains(&format!("'./generated/{stem}'")),
                "packages/protocol/src/messages.ts 没有再导出 {stem}"
            );
        }
    }
}
